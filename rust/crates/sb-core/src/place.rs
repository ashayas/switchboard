//! Port of place.go: where a session may start and whether its agent is installed.

use crate::accounts::account_env;
use crate::agent::Agent;
use crate::hub::Hub;
use crate::providers::{check_bin, install_command, provider_name, provider_or_claude};
use crate::style::go_quote;
use crate::traits::{HostCmd, HostState};
use crate::types::{Meta, Settings, HERE};
use parking_lot::Mutex;
use sb_hosts::{Ctx, HostError};
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Go's filepath.Clean for absolute or relative paths (unix semantics).
pub fn clean_path(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let rooted = p.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|l| *l != "..") {
                    out.pop();
                } else if !rooted {
                    out.push("..");
                }
            }
            x => out.push(x),
        }
    }
    let joined = out.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".into(),
        (false, false) => joined,
    }
}

/// view.go's expandHome: a leading "~" becomes $HOME, then the path is cleaned.
pub fn expand_home(p: &str) -> String {
    let p = match p.strip_prefix('~') {
        Some(rest) => format!("{}{}", home_dir(), rest),
        None => p.to_string(),
    };
    clean_path(&p)
}

pub fn home_dir() -> String {
    std::env::var("HOME").unwrap_or_default()
}

pub fn local_folder(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("folder is required: an absolute path or ~/path".into());
    }
    let dir = expand_home(raw);
    if !Path::new(&dir).is_absolute() {
        return Err(format!("folder {raw} is not an absolute path or ~/path"));
    }
    Ok(dir)
}

/// The local half of `Hub::start_folder`: an existing absolute local folder.
pub fn local_start_folder(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("folder is required: an absolute path or ~/path".into());
    }
    let dir = local_folder(raw)?;
    match std::fs::metadata(&dir) {
        Ok(st) if st.is_dir() => Ok(dir),
        _ => Err(format!("folder {dir} does not exist")),
    }
}

/// Go `envPrefix` (probe.go).
pub fn env_prefix(env: &[String]) -> String {
    let mut out = String::new();
    for kv in env {
        if let Some((k, v)) = kv.split_once('=') {
            if k != "PATH" {
                out.push_str(k);
                out.push('=');
                out.push_str(&sb_hosts::quote(v));
                out.push(' ');
            }
        }
    }
    out
}

/// Go `Settings.translateFolder` (hosts.go).
pub fn translate_folder(set: &Settings, on: &str, dir: &str) -> (String, bool) {
    let Some(c) = set.host(on) else {
        return (dir.to_string(), false);
    };
    let clean = sb_repo::real_path(Path::new(&clean_path(dir)));
    for r in &c.repos {
        if r.local.is_empty() || r.remote.is_empty() {
            continue;
        }
        let l = sb_repo::real_path(Path::new(&clean_path(&expand_home(&r.local))));
        if clean == l {
            return (r.remote.clone(), true);
        }
        if let Ok(rel) = clean.strip_prefix(&l) {
            let rel_s = rel.to_string_lossy().replace('\\', "/");
            if !rel_s.is_empty() && !rel_s.starts_with("..") {
                return (format!("{}/{}", r.remote, rel_s), true);
            }
        }
    }
    (dir.to_string(), false)
}

/// Go `remoteHome` (hosts.go): expands a leading "~" for the machine `on` runs on.
pub fn remote_home(h: &Hub, on: &str, dir: &str) -> String {
    if on.is_empty() {
        return expand_home(dir);
    }
    if !dir.starts_with('~') {
        return dir.to_string();
    }
    let Some(host) = h.hosts().host_for(on) else { return dir.to_string() };
    let ctx = Ctx::background().with_timeout(Duration::from_secs(20));
    match host.info(&ctx) {
        Ok(info) if !info.home.is_empty() => sb_hosts::expand_home(&info, dir),
        _ => dir.to_string(),
    }
}

/// Go `hostReal(on, p)`: resolves symlinks on a remote host.
pub fn host_real(h: &Hub, on: &str, p: &str) -> Option<String> {
    let host = h.hosts().host_for(on)?;
    let ctx = Ctx::background().with_timeout(Duration::from_secs(30));
    let r = host.real_path(&ctx, p).ok()?;
    (!r.is_empty()).then_some(r)
}

impl Hub {
    /// Go `Hub.hostReady`.
    pub fn host_ready(&self, on: &str) -> Result<(), String> {
        if on.is_empty() {
            return Ok(());
        }
        if self.settings().host(on).is_none() {
            return Err(format!("there is no host named {}; list_hosts shows the hosts", go_quote(on)));
        }
        self.hosts().wake_idle(on);
        if let Some(hh) = self.hosts().host_for(on) {
            if hh.state() != HostState::Connected {
                let mut why = "it is unreachable".to_string();
                let last = hh.last_error();
                if !last.is_empty() {
                    why.push_str(": ");
                    why.push_str(&last);
                }
                return Err(format!("host {on}: {why}"));
            }
            return Ok(());
        }
        if self.hosts().host_state(on) != HostState::Connected {
            return Err(format!("host {on}: it is unreachable"));
        }
        Ok(())
    }

    /// Go `Hub.startFolder`.
    pub fn start_folder(&self, on: &str, raw: &str) -> Result<String, String> {
        if raw.is_empty() {
            return Err("folder is required: an absolute path or ~/path".into());
        }
        if on.is_empty() {
            return local_start_folder(raw);
        }
        self.host_ready(on)?;
        let Some(hh) = self.hosts().host_for(on) else {
            return Err(format!("host {on}: it is unreachable"));
        };
        let ctx = Ctx::background().with_timeout(Duration::from_secs(30));
        let is_dir = |p: &str| hh.stat(&ctx, p).is_ok_and(|st| st.dir);
        let (t, ok) = translate_folder(&self.settings(), on, &expand_home(raw));
        if ok {
            let mut t = remote_home(self, on, &t);
            if let Some(real) = host_real(self, on, &t) {
                t = real;
            }
            if is_dir(&t) {
                return Ok(t);
            }
            return Err(format!("{raw} maps to {t} on {on}, which does not exist there"));
        }
        let mut dir = remote_home(self, on, raw);
        if let Some(real) = host_real(self, on, &dir) {
            dir = real;
        }
        if !is_dir(&dir) {
            if std::fs::metadata(expand_home(raw)).is_ok_and(|st| st.is_dir()) {
                return Err(format!(
                    "{raw} is a folder on {HERE} and the repo is not on {on}; add it to the host's repos in Settings > Hosts, or send the repo there first"
                ));
            }
            return Err(format!("folder {dir} does not exist on {on}"));
        }
        Ok(dir)
    }
}

struct BinCheck {
    path: String,
    at: Instant,
}

fn bin_cache() -> &'static Mutex<HashMap<String, BinCheck>> {
    static C: OnceLock<Mutex<HashMap<String, BinCheck>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Go `whichOn`.
pub fn which_on(h: &Hub, on: &str, env: &[String], name: &str) -> Result<String, String> {
    let key = format!("{on}\x00{}\x00{name}", env.join("\x00"));
    {
        let cache = bin_cache().lock();
        if let Some(c) = cache.get(&key) {
            if c.at.elapsed() < Duration::from_secs(60) {
                return Ok(c.path.clone());
            }
        }
    }
    let Some(host) = h.hosts().host_for(on) else {
        return Err(format!("host {on} is not available"));
    };
    let ctx = Ctx::background().with_timeout(Duration::from_secs(20));
    let script = if name == "claude" {
        r#"command -v claude || { [ -x "$HOME/.local/bin/claude" ] && echo "$HOME/.local/bin/claude"; }"#
    } else {
        r#"command -v "$1""#
    };
    let cmd = HostCmd {
        argv: vec!["sh".into(), "-c".into(), script.into(), "sh".into(), name.into()],
        env: env.to_vec(),
        ..Default::default()
    };
    let path = match sb_hosts::output(&ctx, host.as_ref(), cmd) {
        Ok(out) => String::from_utf8_lossy(&out).trim().to_string(),
        Err(HostError::Exit(_)) => String::new(),
        Err(e) => return Err(e.to_string()),
    };
    bin_cache().lock().insert(key, BinCheck { path: path.clone(), at: Instant::now() });
    Ok(path)
}

fn hub_account_env(h: &Hub, on: &str, account: &str) -> Vec<String> {
    let set = h.settings();
    let list = set.accounts_on(on);
    account_env(list, account, |v| remote_home(h, on, v))
}

/// Go `agentOn`.
pub fn agent_on(h: &Hub, on: &str, account: &str, provider: &str) -> Result<String, String> {
    h.host_ready(on)?;
    let env = hub_account_env(h, on, account);
    which_on(h, on, &env, provider).map_err(|e| format!("could not reach {on} to look for {}: {e}", provider_name(provider)))
}

/// Go `checkBinOn`.
pub fn check_bin_on(h: &Hub, on: &str, account: &str, provider: &str) -> Result<(), String> {
    if on.is_empty() {
        let bins: HashMap<String, String> = h.bins.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        return check_bin(&bins, provider).map_err(|e| e.to_string());
    }
    let provider = provider_or_claude(provider);
    let p = agent_on(h, on, account, provider)?;
    if p.is_empty() {
        let os = h
            .hosts()
            .host_for(on)
            .and_then(|hh| hh.info(&Ctx::background().with_timeout(Duration::from_secs(20))).ok())
            .map(|i| i.os)
            .unwrap_or_default();
        return Err(format!(
            "{} is not installed on {on}: {provider} is not on its login PATH. Install it there with `{}`, then try again",
            provider_name(provider),
            install_command(provider, &os)
        ));
    }
    Ok(())
}

/// Go `agentCommand`.
pub fn agent_command(h: &Hub, on: &str, env: &[String], name: &str, args: &str) -> String {
    let mut bin = name.to_string();
    if !on.is_empty() {
        if let Ok(p) = which_on(h, on, env, name) {
            if !p.is_empty() {
                bin = sb_hosts::quote(&p);
            }
        }
    }
    format!("{}{bin} {args}", env_prefix(env))
}

/// Go `terminal(on, script)`.
pub fn terminal(on: &str, script: &str) -> String {
    let mut argv = vec!["ssh".into(), "-t".into(), on.to_string()];
    if !script.is_empty() {
        argv.push(sb_hosts::remote_command(script));
    }
    sb_hosts::line(&argv)
}

/// Text telling the user how to log an agent in. `remote_terminal` is the command
/// that opens a terminal on the host (e.g. from `terminal(on, remote)`).
pub fn login_hint(agent: &str, on: &str, remote_terminal: &str, local: &str) -> String {
    if on.is_empty() {
        return format!("{agent} is not logged in. Run `{local}` in a terminal, then send again.");
    }
    format!("{agent} is not logged in on {on}. Run `{remote_terminal}` in a terminal, then send again.")
}

/// Go `loginHint(agent, on, remote, local)` wrapping `terminal(on, remote)`.
pub fn login_hint_for(agent: &str, on: &str, remote: &str, local: &str) -> String {
    let rt = if on.is_empty() { String::new() } else { terminal(on, remote) };
    login_hint(agent, on, &rt, local)
}

/// Go `reachable(a)`.
pub fn reachable(a: &Agent) -> Result<(), String> {
    let m = a.snapshot().meta;
    if m.host.is_empty() {
        return Ok(());
    }
    let state = a
        .hub()
        .map(|h| h.hosts().host_state(&m.host))
        .unwrap_or(HostState::Connected);
    if state == HostState::Connected {
        return Ok(());
    }
    Err(format!(
        "{} runs on {}, which is unreachable right now; try again when it is back, or send a message, which waits until then",
        m.title, m.host
    ))
}

fn signed_in_cache() -> &'static Mutex<HashMap<String, Instant>> {
    static C: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Go `claudeSignedIn`.
pub fn claude_signed_in(h: &Hub, m: &Meta) -> Result<(), String> {
    if m.host.is_empty() {
        return Ok(());
    }
    let env = hub_account_env(h, &m.host, &m.account);
    let key = format!("{}\x00{}", m.host, env.join("\x00"));
    {
        let cache = signed_in_cache().lock();
        if let Some(at) = cache.get(&key) {
            if at.elapsed() < Duration::from_secs(5 * 60) {
                return Ok(());
            }
        }
    }
    let Some(host) = h.hosts().host_for(&m.host) else {
        return Ok(());
    };
    let ctx = Ctx::background().with_timeout(Duration::from_secs(30));
    let Ok(r) = host.run(
        &ctx,
        HostCmd {
            argv: vec!["claude".into(), "auth".into(), "status".into()],
            env: env.clone(),
            ..Default::default()
        },
    ) else {
        return Ok(());
    };
    if r.code != 0 {
        let cmd = agent_command(h, &m.host, &env, "claude", "auth login");
        return Err(login_hint_for("Claude", &m.host, &cmd, "claude auth login"));
    }
    signed_in_cache().lock().insert(key, Instant::now());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::{HostApi, HostProc, HostResult, HostSpec, HostsHub};
    use crate::types::{HostConfig, RepoMap};
    use sb_hosts::{FileInfo, Info, Load, Usage};
    use std::any::Any;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    struct FakeHost {
        state: HostState,
        last_err: String,
        home: String,
        dirs: Vec<String>,
    }
    impl HostApi for FakeHost {
        fn name(&self) -> &str { "vm" }
        fn is_local(&self) -> bool { false }
        fn state(&self) -> HostState { self.state }
        fn last_error(&self) -> String { self.last_err.clone() }
        fn info(&self, _ctx: &Ctx) -> sb_hosts::HostResult<Info> {
            Ok(Info { os: "linux".into(), home: self.home.clone(), temp: "/tmp".into(), ..Default::default() })
        }
        fn run(&self, _ctx: &Ctx, _c: HostCmd) -> sb_hosts::HostResult<HostResult> {
            Ok(HostResult { code: 1, ..Default::default() })
        }
        fn start(&self, _s: HostSpec, _on_line: Box<dyn Fn(&[u8]) + Send + Sync>) -> sb_hosts::HostResult<Arc<dyn HostProc>> {
            Err(HostError::Other("unused".into()))
        }
        fn read_file(&self, _ctx: &Ctx, _path: &str, _max: i64) -> sb_hosts::HostResult<Vec<u8>> { Err(HostError::Offline) }
        fn write_file(&self, _ctx: &Ctx, _path: &str, _data: &[u8], _mode: u32) -> sb_hosts::HostResult<()> { Err(HostError::Offline) }
        fn stat(&self, _ctx: &Ctx, path: &str) -> sb_hosts::HostResult<FileInfo> {
            if self.dirs.iter().any(|d| path == d || path.starts_with(&format!("{d}/"))) {
                Ok(FileInfo { dir: true, ..Default::default() })
            } else {
                Err(HostError::NotExist(path.into()))
            }
        }
        fn remove(&self, _ctx: &Ctx, _path: &str) -> sb_hosts::HostResult<()> { Err(HostError::Offline) }
        fn remove_all(&self, _ctx: &Ctx, _path: &str) -> sb_hosts::HostResult<()> { Err(HostError::Offline) }
        fn mkdir_all(&self, _ctx: &Ctx, _path: &str, _mode: u32) -> sb_hosts::HostResult<()> { Err(HostError::Offline) }
        fn real_path(&self, _ctx: &Ctx, path: &str) -> sb_hosts::HostResult<String> { Ok(path.to_string()) }
        fn copy_file(&self, _ctx: &Ctx, _src: &str, _dst: &str) -> sb_hosts::HostResult<()> { Err(HostError::Offline) }
        fn temp_file(&self, _ctx: &Ctx, _prefix: &str) -> sb_hosts::HostResult<String> { Err(HostError::Offline) }
        fn read_at(&self, _ctx: &Ctx, _path: &str, _off: i64, _n: usize) -> sb_hosts::HostResult<Vec<u8>> { Err(HostError::Offline) }
        fn append(&self, _ctx: &Ctx, _path: &str, _data: &[u8]) -> sb_hosts::HostResult<()> { Err(HostError::Offline) }
        fn load(&self, _ctx: &Ctx) -> sb_hosts::HostResult<Load> { Err(HostError::Offline) }
        fn usage(&self, _ctx: &Ctx, _pids: &[i32]) -> sb_hosts::HostResult<HashMap<i32, Usage>> { Err(HostError::Offline) }
        fn relay(&self, _ctx: &Ctx, _port: u16) -> sb_hosts::HostResult<u16> { Err(HostError::Offline) }
    }
    struct FakeHostsHub {
        host: Arc<FakeHost>,
    }
    impl HostsHub for FakeHostsHub {
        fn host_for(&self, name: &str) -> Option<Arc<dyn HostApi>> {
            (name == "vm").then(|| self.host.clone() as Arc<dyn HostApi>)
        }
        fn host_state(&self, name: &str) -> HostState {
            if name == "vm" { self.host.state } else { HostState::Connected }
        }
        fn as_any(&self) -> &dyn Any { self }
    }

    #[test]
    fn clean_path_matches_go() {
        for (inp, want) in [("", "."), ("/a/./b/../c/", "/a/c"), ("a/../..", ".."), ("/..", "/"), ("//x//y", "/x/y"), ("./", ".")] {
            assert_eq!(clean_path(inp), want, "{inp}");
        }
    }

    #[test]
    fn local_folder_needs_an_absolute_path() {
        assert!(local_folder("").unwrap_err().contains("folder is required"));
        assert!(local_folder(".").unwrap_err().contains("not an absolute path"));
        assert_eq!(local_folder("/tmp/x/").unwrap(), "/tmp/x");
        let d = tempfile::tempdir().unwrap();
        let p = d.path().to_str().unwrap();
        assert!(local_start_folder(p).is_ok());
        assert!(local_start_folder(&format!("{p}/nope")).unwrap_err().contains("does not exist"));
    }

    #[test]
    fn remote_start_folder_and_host_ready_work() {
        let local_repo = tempfile::tempdir().unwrap();
        let lr = local_repo.path().to_string_lossy().into_owned();
        let h = Hub::new(BTreeMap::new(), "");
        h.mu.lock().settings.hosts.push(HostConfig {
            name: "vm".into(),
            repos: vec![RepoMap { local: lr.clone(), remote: "~/work/app".into() }],
            ..Default::default()
        });
        let fh = Arc::new(FakeHost {
            state: HostState::Connected,
            last_err: String::new(),
            home: "/home/zaphod".into(),
            dirs: vec!["/home/zaphod/work/app".into()],
        });
        h.install_hosts(Arc::new(FakeHostsHub { host: fh }));

        assert!(h.host_ready("missing").unwrap_err().contains("no host named \"missing\""));
        assert!(h.host_ready("vm").is_ok());
        assert_eq!(h.start_folder("vm", &lr).unwrap(), "/home/zaphod/work/app");
        assert_eq!(h.start_folder("vm", &format!("{lr}/sub")).unwrap(), "/home/zaphod/work/app/sub");
        assert!(h.start_folder("vm", "/nope").unwrap_err().contains("does not exist on vm"));
    }

    #[test]
    fn host_ready_includes_last_error() {
        let h = Hub::new(BTreeMap::new(), "");
        h.mu.lock().settings.hosts.push(HostConfig { name: "vm".into(), ..Default::default() });
        let fh = Arc::new(FakeHost {
            state: HostState::Unreachable,
            last_err: "connection refused".into(),
            home: "/home/zaphod".into(),
            dirs: vec![],
        });
        h.install_hosts(Arc::new(FakeHostsHub { host: fh }));
        assert_eq!(h.host_ready("vm").unwrap_err(), "host vm: it is unreachable: connection refused");
    }

    #[test]
    fn terminal_and_env_prefix_match_go() {
        assert_eq!(terminal("vm", "claude auth login"), "ssh -t vm 'claude auth login'");
        assert_eq!(terminal("vm", ""), "ssh -t vm");
        assert_eq!(env_prefix(&["PATH=/bin".into(), "FOO=bar baz".into()]), "FOO='bar baz' ");
    }

    #[test]
    fn reachable_reports_offline_host() {
        let h = Hub::new(BTreeMap::new(), "");
        let fh = Arc::new(FakeHost {
            state: HostState::Unreachable,
            last_err: String::new(),
            home: "/home/zaphod".into(),
            dirs: vec![],
        });
        h.install_hosts(Arc::new(FakeHostsHub { host: fh }));
        let a = Agent::new(Arc::downgrade(&h), Meta { title: "Marvin".into(), host: "vm".into(), ..Default::default() });
        assert!(reachable(&a).unwrap_err().contains("Marvin runs on vm, which is unreachable"));
    }
}
