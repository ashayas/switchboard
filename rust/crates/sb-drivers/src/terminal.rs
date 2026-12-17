//! Terminal & sign-in command helpers (ports of `host/quote.go`, `host/docker.go`,
//! `host/ssh.go`, `place.go` terminal/loginHint/agentCommand/binCache).
//!
//! Used by drivers when reporting sign-in instructions and tested by `terminal_test.go`.

use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// Go `host.Quote`.
pub fn shell_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".into();
    }
    let safe = s.chars().all(|r| r.is_ascii_alphanumeric() || "@%_+=:,./-".contains(r));
    if safe && !s.starts_with('-') && !s.starts_with('=') {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Go `host.Join`.
pub fn shell_join(argv: &[String]) -> String {
    argv.iter().map(|a| shell_quote(a)).collect::<Vec<_>>().join(" ")
}

/// Go `host.Line`: quotes argv for display/copy-paste, leaving plain `-flags` unquoted.
pub fn shell_line(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            if a.len() > 1 && a.starts_with('-') && shell_quote(&a[1..]) == a[1..] {
                a.clone()
            } else {
                shell_quote(a)
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Go `host.RemoteCommand`.
pub fn remote_command(script: &str) -> String {
    let plain = script.chars().all(|r| r.is_ascii_alphanumeric() || " -_./:@%+,".contains(r));
    if plain {
        script.to_string()
    } else {
        format!("sh -c {}", shell_quote(script))
    }
}

/// Go `envPrefix` (hosts.go).
pub fn env_prefix(env: &[String]) -> String {
    if env.is_empty() {
        return String::new();
    }
    let mut parts = Vec::with_capacity(env.len());
    for kv in env {
        if let Some((k, v)) = kv.split_once('=') {
            parts.push(format!("{k}={}", shell_quote(v)));
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("env {} ", parts.join(" "))
    }
}

/// A host that knows how to open an interactive terminal running `script`.
pub trait TerminalHost: Send + Sync {
    fn terminal(&self, script: &str) -> String;
}

/// Go `host.Docker` terminal command builder (`host/docker.go`).
#[derive(Clone, Debug, Default)]
pub struct DockerHost {
    pub name: String,
    pub context: String,
    pub container: String,
    pub user: String,
    pub folder: String,
}

impl DockerHost {
    pub fn new(name: &str, context: &str, container: &str, user: &str, folder: &str) -> Self {
        Self {
            name: name.into(),
            context: context.into(),
            container: container.into(),
            user: user.into(),
            folder: folder.into(),
        }
    }

    fn docker_argv(&self, args: Vec<String>) -> Vec<String> {
        let mut out = vec!["docker".to_string()];
        if !self.context.is_empty() {
            out.push("--context".into());
            out.push(self.context.clone());
        }
        out.extend(args);
        out
    }

    fn target(&self, sub: &str, flags: &[&str]) -> (String, Vec<String>) {
        let mut args = vec![sub.to_string()];
        args.extend(flags.iter().map(|s| s.to_string()));
        if !self.user.is_empty() {
            args.push("-u".into());
            args.push(self.user.clone());
        }
        (self.container.clone(), args)
    }
}

impl TerminalHost for DockerHost {
    fn terminal(&self, script: &str) -> String {
        let (mut c, mut args) = self.target("exec", &["-it"]);
        if c.is_empty() {
            c = "<container>".into();
        }
        args.extend([c, "sh".into(), "-l".into()]);
        if !script.is_empty() {
            args.push("-c".into());
            args.push(script.into());
        }
        shell_line(&self.docker_argv(args))
    }
}

/// Go `host.SSH` terminal command builder (`host/ssh.go`).
#[derive(Clone, Debug, Default)]
pub struct SshHost {
    pub name: String,
    pub target: String,
    pub opts: Vec<String>,
}

impl SshHost {
    pub fn new(name: &str, target: &str, opts: Vec<String>) -> Self {
        Self { name: name.into(), target: target.into(), opts }
    }
}

impl TerminalHost for SshHost {
    fn terminal(&self, script: &str) -> String {
        let mut argv = vec!["ssh".to_string()];
        argv.extend(self.opts.iter().cloned());
        argv.push("-t".into());
        argv.push(self.target.clone());
        if !script.is_empty() {
            argv.push(remote_command(script));
        }
        shell_line(&argv)
    }
}

/// Go `hostd.Host` wrapper delegating `Terminal` to its inner host.
pub struct HostdWrapper {
    pub inner: Arc<dyn TerminalHost>,
}

impl TerminalHost for HostdWrapper {
    fn terminal(&self, script: &str) -> String {
        self.inner.terminal(script)
    }
}

#[derive(Clone)]
struct BinCheck {
    path: String,
    at: Instant,
}

static TERMINAL_HOSTS: OnceLock<Mutex<HashMap<String, Arc<dyn TerminalHost>>>> = OnceLock::new();
static BIN_CACHE: OnceLock<Mutex<HashMap<String, BinCheck>>> = OnceLock::new();

fn hosts_map() -> &'static Mutex<HashMap<String, Arc<dyn TerminalHost>>> {
    TERMINAL_HOSTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn bin_cache_map() -> &'static Mutex<HashMap<String, BinCheck>> {
    BIN_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn register_terminal_host(name: &str, h: Arc<dyn TerminalHost>) {
    hosts_map().lock().insert(name.into(), h);
}

pub fn unregister_terminal_host(name: &str) {
    hosts_map().lock().remove(name);
}

pub fn bin_cache_key(on: &str, env: &[String], name: &str) -> String {
    format!("{on}\x00{}\x00{name}", env.join("\x00"))
}

pub fn set_bin_cache(key: &str, path: &str) {
    bin_cache_map().lock().insert(key.into(), BinCheck { path: path.into(), at: Instant::now() });
}

pub fn remove_bin_cache(key: &str) {
    bin_cache_map().lock().remove(key);
}

/// Go `whichOn` cache lookup (returns `Some(path)` if fresh within 1 minute).
pub fn cached_which_on(on: &str, env: &[String], name: &str) -> Option<String> {
    let key = bin_cache_key(on, env, name);
    let g = bin_cache_map().lock();
    let c = g.get(&key)?;
    if c.at.elapsed() < Duration::from_secs(60) {
        Some(c.path.clone())
    } else {
        None
    }
}

/// Go `terminal(on, script)` (place.go).
pub fn terminal(on: &str, script: &str) -> String {
    if let Some(h) = hosts_map().lock().get(on).cloned() {
        return h.terminal(script);
    }
    let mut argv = vec!["ssh".to_string(), "-t".into(), on.to_string()];
    if !script.is_empty() {
        argv.push(remote_command(script));
    }
    shell_line(&argv)
}

/// Go `agentCommand(on, env, name, args)` (place.go).
pub fn agent_command(on: &str, env: &[String], name: &str, args: &str) -> String {
    let mut bin = name.to_string();
    if !on.is_empty() {
        if let Some(p) = cached_which_on(on, env, name) {
            if !p.is_empty() {
                bin = shell_quote(&p);
            }
        }
    }
    format!("{}{bin} {args}", env_prefix(env))
}

/// Go `loginHint(agent, on, remote, local)` (place.go).
pub fn login_hint(agent: &str, on: &str, remote: &str, local: &str) -> String {
    if on.is_empty() {
        return format!("{agent} is not logged in. Run `{local}` in a terminal, then send again.");
    }
    format!(
        "{agent} is not logged in on {on}. Run `{}` in a terminal, then send again.",
        terminal(on, remote)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Port of `terminal_test.go:TestSignInFixesAreCommandsThatReachTheHost`.
    #[test]
    fn sign_in_fixes_are_commands_that_reach_the_host() {
        let ct = Arc::new(DockerHost::new("ct", "", "box", "dev", ""));
        register_terminal_host("ct", Arc::new(HostdWrapper { inner: ct }));
        register_terminal_host(
            "ws",
            Arc::new(SshHost::new("ws", "cs.ws", vec!["-F".into(), "/sb/ssh/config".into()])),
        );
        let got = login_hint("Claude", "ct", "claude auth login", "claude auth login");
        assert!(
            got.contains("docker exec -it -u dev box sh -l -c 'claude auth login'") && !got.contains("ssh"),
            "container fix: {got}"
        );
        let got = login_hint("Claude", "ws", "claude auth login", "claude auth login");
        assert!(
            got.contains("ssh -F /sb/ssh/config -t cs.ws 'claude auth login'"),
            "hosted workspace fix: {got}"
        );
        unregister_terminal_host("ct");
        unregister_terminal_host("ws");
    }

    /// Port of `terminal_test.go:TestLoginHintUsesResolvedPath`.
    #[test]
    fn login_hint_uses_resolved_path() {
        register_terminal_host("magrathea", Arc::new(SshHost::new("magrathea", "magrathea", vec![])));
        let key = bin_cache_key("magrathea", &[], "claude");
        set_bin_cache(&key, "/Users/slartibartfast/.local/bin/claude");
        let got = login_hint(
            "Claude",
            "magrathea",
            &agent_command("magrathea", &[], "claude", "auth login"),
            "claude auth login",
        );
        unregister_terminal_host("magrathea");
        remove_bin_cache(&key);
        assert!(
            got.contains("'/Users/slartibartfast/.local/bin/claude auth login'"),
            "hint: {got}"
        );
    }
}
