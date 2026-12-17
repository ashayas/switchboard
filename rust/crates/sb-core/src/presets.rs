//! Hosted-workspace presets (GitHub Codespaces, Coder): their ssh entries, wake commands and
//! idle close. Port of presets.go's logic; making the ssh host and the idle watcher come once
//! the hub and sb-hosts land.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use parking_lot::Mutex;
use serde::Deserialize;

use crate::effort::go_quote;

/// Minutes a preset host may sit idle before its connection closes, unless set otherwise.
pub const PRESET_IDLE: i32 = 20;

static PRESET_MU: Mutex<()> = Mutex::new(());

/// The ssh config Switchboard writes for its preset hosts, under the data dir.
pub fn ssh_config_path(data_dir: &std::path::Path) -> std::io::Result<PathBuf> {
    let dir = data_dir.join("switchboard").join("ssh");
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(dir.join("config"))
}

/// The named blocks in a config written by [`preset_config_text`].
pub fn preset_blocks(s: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut name = String::new();
    let mut body: Vec<&str> = Vec::new();
    for line in s.lines() {
        if let Some(n) = line.strip_prefix("# switchboard host ") {
            name = n.to_string();
            body.clear();
        } else if !name.is_empty() && line == format!("# end {name}") {
            out.insert(std::mem::take(&mut name), body.join("\n"));
        } else if !name.is_empty() {
            body.push(line);
        }
    }
    out
}

/// The ssh alias in `entries` for `workspace`: a Host whose dotted parts include the
/// workspace, or a one-star pattern with the workspace put in. A codespace with a single
/// entry takes it whatever its name.
pub fn preset_alias(preset: &str, workspace: &str, entries: &str) -> String {
    let mut hosts: Vec<String> = Vec::new();
    for line in entries.split('\n') {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 2 || !f[0].eq_ignore_ascii_case("Host") {
            continue;
        }
        let p = f[1];
        if !p.contains(['*', '?']) {
            hosts.push(p.to_string());
        } else if p != "*" && p.matches('*').count() == 1 && !p.contains('?') {
            hosts.push(p.replacen('*', workspace, 1));
        }
    }
    if let Some(h) = hosts.iter().find(|h| h.split('.').any(|part| part == workspace)) {
        return h.clone();
    }
    if preset == "codespaces" && hosts.len() == 1 {
        return hosts.remove(0);
    }
    String::new()
}

/// Go `host.Quote`: single-quotes `s` for a POSIX shell unless it is plainly safe.
pub fn shell_quote(s: &str) -> String {
    sb_hosts::quote(s)
}

pub fn shell_join(argv: &[&str]) -> String {
    sb_hosts::join(argv)
}

fn cmd_safe(a: &str) -> bool {
    !a.is_empty() && a.chars().all(|c| c.is_ascii_alphanumeric() || "._/-".contains(c))
}

/// A shell line that runs `argv` with its output thrown away and never fails. On Windows
/// (cmd.exe) it is refused, as "", when an argument would need quoting.
pub fn quietly(argv: &[&str], windows: bool) -> String {
    if !windows {
        return shell_join(argv) + " >/dev/null 2>&1; true";
    }
    if !argv.iter().all(|a| cmd_safe(a)) {
        return String::new();
    }
    argv.join(" ") + " >NUL 2>&1 & exit /b 0"
}

/// The command that starts a stopped workspace, run on this machine before connecting.
pub fn preset_wake(preset: &str, workspace: &str) -> String {
    let windows = cfg!(windows);
    match preset {
        "codespaces" => {
            let path = format!("/user/codespaces/{workspace}/start");
            quietly(&["gh", "api", "-X", "POST", &path], windows)
        }
        "coder" => quietly(&["coder", "start", "--yes", workspace], windows),
        _ => String::new(),
    }
}

/// The idle-close minutes a host config means: its own, 0 for never, or the preset default.
/// Port of HostConfig.idleMinutes on its two fields.
pub fn idle_minutes(idle: i32, preset: &str) -> i32 {
    if idle != 0 {
        return idle.max(0);
    }
    if !preset.is_empty() {
        return PRESET_IDLE;
    }
    0
}

/// What the settings field shows for a host's idle close.
pub fn idle_shown(idle: i32, preset: &str) -> String {
    idle_minutes(idle, preset).to_string()
}

/// Reads the idle-close field: a positive number of minutes, or -1 (never) for 0 or junk, so
/// a preset host can be told never to close.
pub fn idle_field(text: &str) -> i32 {
    match text.trim().parse::<i32>() {
        Ok(n) if n > 0 => n,
        _ => -1,
    }
}

/// Why a Codespace cannot be reached, from `gh codespace list --json name,state`; "" when
/// it is available or the list cannot be read.
pub fn codespace_state(out: &[u8], name: &str) -> String {
    #[derive(Deserialize)]
    struct Cs {
        #[serde(default, alias = "Name", alias = "name")]
        name: String,
        #[serde(default, alias = "State", alias = "state")]
        state: String,
    }
    let Ok(list) = serde_json::from_slice::<Vec<Cs>>(out) else { return String::new() };
    for cs in list {
        if cs.name == name {
            if !cs.state.is_empty() && cs.state != "Available" {
                return format!("the Codespace is {}", cs.state.to_lowercase());
            }
            return String::new();
        }
    }
    format!("there is no Codespace named {name}")
}

/// Why a Coder workspace cannot be reached, from `coder list -o json`.
pub fn coder_state(out: &[u8], name: &str) -> String {
    #[derive(Deserialize)]
    struct Build {
        #[serde(default)]
        status: String,
    }
    #[derive(Deserialize)]
    struct W {
        #[serde(default)]
        name: String,
        #[serde(default)]
        latest_build: Option<Build>,
    }
    let Ok(list) = serde_json::from_slice::<Vec<W>>(out) else { return String::new() };
    for w in list {
        if w.name == name {
            let st = w.latest_build.map(|b| b.status).unwrap_or_default();
            if !st.is_empty() && st != "running" {
                return format!("the Coder workspace is {st}");
            }
            return String::new();
        }
    }
    format!("there is no Coder workspace named {name}")
}

/// The whole ssh config: each preset host's entries in its own block, then the user's own
/// config, so a workspace's settings win over the user's `Host *`.
pub fn preset_config_text(user_config: &str, blocks: &BTreeMap<String, String>) -> String {
    let mut b = String::from("# Written by Switchboard for its hosted workspace hosts.\n");
    for (name, body) in blocks {
        b += &format!("\n# switchboard host {name}\n{}\n# end {name}\n", body.trim());
    }
    b += &format!("\nMatch all\nInclude {user_config}\n");
    b
}

fn output_with_timeout(mut cmd: std::process::Command, limit: Duration) -> anyhow::Result<std::process::Output> {
    use std::process::Stdio;
    let child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let id = child.id();
    let (tx, rx) = crossbeam_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(limit) {
        Ok(out) => Ok(out?),
        Err(_) => {
            #[cfg(unix)]
            let _ = std::process::Command::new("kill").arg("-9").arg(id.to_string()).status();
            #[cfg(not(unix))]
            let _ = id;
            anyhow::bail!("timed out after {limit:?}")
        }
    }
}

/// Go's exitText: a failed command's stderr when it wrote any, else the error.
fn exit_text(out: &std::process::Output) -> String {
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !err.is_empty() {
        return err;
    }
    match out.status.code() {
        Some(c) => format!("exit status {c}"),
        None => "signal: killed".into(),
    }
}

/// Asks the preset's CLI for the workspace's ssh entries, writes them into Switchboard's own
/// ssh config next to the other preset hosts, and returns (alias, config path).
/// Port of presetConfig on a HostConfig's name, preset and workspace.
pub fn preset_config(name: &str, preset: &str, workspace: &str, data_dir: &std::path::Path) -> anyhow::Result<(String, PathBuf)> {
    let limit = Duration::from_secs(120);
    let entries = match preset {
        "codespaces" => {
            let mut c = std::process::Command::new("gh");
            c.args(["codespace", "ssh", "--config", "-c", workspace]);
            let out = output_with_timeout(c, limit)?;
            if !out.status.success() {
                anyhow::bail!("gh codespace ssh --config: {}", exit_text(&out));
            }
            String::from_utf8_lossy(&out.stdout).into_owned()
        }
        "coder" => {
            let tmp = std::env::temp_dir().join(format!("switchboard-coder-{}-{}", std::process::id(), name));
            std::fs::write(&tmp, "")?;
            let mut c = std::process::Command::new("coder");
            c.arg("config-ssh").arg("--yes").arg("--ssh-config-file").arg(&tmp);
            let out = output_with_timeout(c, limit);
            let read = std::fs::read_to_string(&tmp);
            let _ = std::fs::remove_file(&tmp);
            let out = out?;
            if !out.status.success() {
                let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
                text += &String::from_utf8_lossy(&out.stderr);
                anyhow::bail!("coder config-ssh: {}", text.trim());
            }
            read?
        }
        _ => anyhow::bail!("unknown preset {}", go_quote(preset)),
    };
    let alias = preset_alias(preset, workspace, &entries);
    if alias.is_empty() {
        anyhow::bail!("{preset} printed no ssh entry for {workspace}");
    }
    let config = ssh_config_path(data_dir)?;
    let _g = PRESET_MU.lock();
    let old = std::fs::read_to_string(&config).unwrap_or_default();
    let mut blocks = preset_blocks(&old);
    blocks.insert(name.to_string(), entries);
    let home = crate::providers::home_dir().unwrap_or_default();
    let user = home.join(".ssh").join("config");
    std::fs::write(&config, preset_config_text(&user.to_string_lossy(), &blocks)).with_context(|| format!("write {}", config.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600));
    }
    Ok((alias, config))
}

/// Why the preset's workspace cannot be reached, asked of its CLI; "" when it seems fine.
pub fn preset_state(preset: &str, workspace: &str) -> String {
    let limit = Duration::from_secs(30);
    let (bin, args): (&str, &[&str]) = match preset {
        "codespaces" => ("gh", &["codespace", "list", "--json", "name,state"]),
        "coder" => ("coder", &["list", "-o", "json"]),
        _ => return String::new(),
    };
    let mut c = std::process::Command::new(bin);
    c.args(args);
    match output_with_timeout(c, limit) {
        Ok(out) if out.status.success() => {
            if preset == "codespaces" {
                codespace_state(&out.stdout, workspace)
            } else {
                coder_state(&out.stdout, workspace)
            }
        }
        _ => String::new(),
    }
}

impl crate::types::HostConfig {
    /// Go `HostConfig.idleMinutes()`.
    pub fn effective_idle_minutes(&self) -> i32 {
        idle_minutes(self.idle_minutes as i32, &self.preset)
    }

    /// Go `idleShown(c)`.
    pub fn idle_shown(&self) -> String {
        idle_shown(self.idle_minutes as i32, &self.preset)
    }

    /// Go `presetAlias(c, entries)`.
    pub fn preset_alias(&self, entries: &str) -> String {
        preset_alias(&self.preset, &self.workspace, entries)
    }

    /// Go `presetWake(c)`.
    pub fn preset_wake(&self) -> String {
        preset_wake(&self.preset, &self.workspace)
    }

    /// Go `presetState(c)`.
    pub fn preset_state(&self) -> String {
        preset_state(&self.preset, &self.workspace)
    }
}

impl crate::hub::Hub {
    /// Go `Hub.watchIdleHosts()`: tracks per-host busy timestamps once a minute and closes
    /// idle connections once they exceed `c.effective_idle_minutes()`.
    pub fn watch_idle_hosts(self: &std::sync::Arc<Self>) {
        let h = std::sync::Arc::downgrade(self);
        std::thread::spawn(move || {
            let mut busy: std::collections::HashMap<String, std::time::Instant> = Default::default();
            loop {
                std::thread::sleep(Duration::from_secs(60));
                let Some(hub) = h.upgrade() else { return };
                let now = std::time::Instant::now();
                for a in hub.agents() {
                    let s = a.snapshot();
                    if a.holds_slot() || s.state == crate::types::State::Background {
                        busy.insert(s.meta.host, now);
                    }
                }
                for c in hub.settings().hosts {
                    let mins = c.effective_idle_minutes();
                    if mins == 0 || hub.hosts().host_state(&c.name) != crate::traits::HostState::Connected {
                        continue;
                    }
                    let last = *busy.entry(c.name.clone()).or_insert(now);
                    if now.duration_since(last) >= Duration::from_secs(mins as u64 * 60) {
                        if let Some(host) = hub.hosts().host_for(&c.name) {
                            if let Some(d) = host.as_hostd() {
                                d.suspend();
                            } else if let Some(closer) = host.as_closer() {
                                closer.close();
                            }
                        }
                        busy.remove(&c.name);
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preset_finds_its_workspace_host_and_keeps_other_hosts_blocks() {
        let entries = "Host *\n  User x\nHost cs.fluffy-tribble.main\n  HostName localhost\n";
        assert_eq!(preset_alias("codespaces", "fluffy-tribble", entries), "cs.fluffy-tribble.main");
        let blocks = preset_blocks("# Written\nInclude x\n\n# switchboard host a\nHost a1\n# end a\n\n# switchboard host b\nHost b1\n  Port 2\n# end b\n");
        assert_eq!(blocks["a"], "Host a1");
        assert_eq!(blocks["b"], "Host b1\n  Port 2");
    }

    #[test]
    fn a_stopped_workspace_is_named_in_the_connect_error() {
        assert_eq!(
            codespace_state(br#"[{"name":"fluffy","state":"Shutdown"},{"name":"other","state":"Available"}]"#, "fluffy"),
            "the Codespace is shutdown"
        );
        assert_eq!(codespace_state(br#"[{"name":"other","state":"Available"}]"#, "other"), "");
        assert_eq!(coder_state(br#"[{"name":"dev","latest_build":{"status":"stopped"}}]"#, "dev"), "the Coder workspace is stopped");
        assert_eq!(coder_state(b"[]", "dev"), "there is no Coder workspace named dev");
    }

    #[test]
    fn a_workspaces_own_ssh_entries_come_before_the_users_host_star() {
        if crate::providers::look_path("ssh").is_none() {
            eprintln!("no ssh");
            return;
        }
        let dir = std::env::temp_dir().join(format!("sb-core-b-ssh-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let user = dir.join("user_config");
        std::fs::write(&user, "Host *\n  User someone\n  ServerAliveInterval 7\n").unwrap();
        let cfg = dir.join("config");
        let blocks = BTreeMap::from([("cs".to_string(), "Host cs.x\n  User codespace\n  HostName 127.0.0.1".to_string())]);
        std::fs::write(&cfg, preset_config_text(&user.to_string_lossy(), &blocks)).unwrap();
        let out = std::process::Command::new("ssh").arg("-G").arg("-F").arg(&cfg).arg("cs.x").output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let out = String::from_utf8_lossy(&out.stdout);
        assert!(out.contains("\nuser codespace\n"), "the user's Host * won over the workspace's own user");
        assert!(out.contains("\nserveraliveinterval 7\n"), "the user's own settings were dropped");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_coder_wildcard_entry_names_the_workspace() {
        let entries = "Host coder.*\n  ProxyCommand coder ssh --stdio %h\nHost *\n  User x\n";
        assert_eq!(preset_alias("coder", "dev", entries), "coder.dev");
    }

    #[test]
    fn a_coder_host_connects_only_to_the_workspace_it_names() {
        let entries = "Host coder.api-v2\n  HostName x\nHost coder.api\n  HostName y\nHost coder.web\n  HostName z\n";
        assert_eq!(preset_alias("coder", "api", entries), "coder.api");
        assert_eq!(preset_alias("coder", "gone", entries), "");
    }

    #[test]
    fn idle_close_zero_means_never_on_every_host() {
        assert_eq!(idle_shown(0, "codespaces"), "20", "a preset host's field shows its 20 minute default");
        let idle = idle_field("0");
        assert_eq!(idle_minutes(idle, "codespaces"), 0, "0 on a preset host closes");
        assert_eq!(idle_shown(idle, "codespaces"), "0");
        assert_eq!(idle_minutes(idle_field("45"), "codespaces"), 45);
        assert_eq!(idle_shown(0, ""), "0", "a plain host shows idle close");
        assert_eq!(idle_minutes(0, ""), 0);
    }

    // The Go test sets PATH for the whole process; here the fake gh is put first on PATH for
    // the shell that runs the wake line only.
    #[cfg(unix)]
    #[test]
    fn a_workspace_is_woken_quietly_through_this_machines_shell() {
        use std::os::unix::fs::PermissionsExt;
        let bin = std::env::temp_dir().join(format!("sb-core-b-gh-{}", std::process::id()));
        std::fs::create_dir_all(&bin).unwrap();
        let log = bin.join("log");
        let fake = format!("#!/bin/sh\necho \"$@\" >> {}\necho noise\nexit 1\n", log.display());
        let gh = bin.join("gh");
        std::fs::write(&gh, fake).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
        let out = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(preset_wake("codespaces", "fluffy-tribble"))
            .env("PATH", path)
            .output()
            .unwrap();
        assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty(), "the wake failed or spoke: {out:?}");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "api -X POST /user/codespaces/fluffy-tribble/start\n");
        let _ = std::fs::remove_dir_all(&bin);
    }

    #[test]
    fn quoting_matches_host_quote() {
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("a/b.c"), "a/b.c");
        assert_eq!(shell_quote("-X"), "'-X'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(quietly(&["coder", "start", "a b"], true), "");
    }
}
