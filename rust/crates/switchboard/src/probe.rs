//! Port of probe.go's logic: testing a host's reachability, git version, installed agent
//! CLIs & sign-in status, helper/logind linger, leftover agents, container volumes, and
//! running remote install commands.

use std::sync::Arc;
use std::time::Duration;

use sb_core::accounts::account_touches;
use sb_core::hub::Hub;
use sb_core::providers::{install_command, provider_name, PROVIDERS};
use sb_core::types::{Account, Meta, HERE};
use sb_hosts::{Cmd, Ctx, Host, Info};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProbeRow {
    pub what: String,
    pub found: String,
    pub fix: String,
    pub ok: bool,
    pub install: String,
}

/// Go's `agentSignIn` table.
pub fn agent_sign_in(provider: &str) -> Option<(&'static str, &'static str)> {
    match provider {
        "claude" => Some(("auth status", "auth login")),
        "codex" => Some(("login status", "login --device-auth")),
        _ => None,
    }
}

/// Go's `terminal(on, script)` (place.go) for plain SSH fallback.
pub fn ssh_terminal(on: &str, script: &str) -> String {
    let mut argv = vec!["ssh".to_string(), "-t".into(), on.to_string()];
    if !script.is_empty() {
        argv.push(sb_hosts::remote_command(script));
    }
    sb_hosts::line(&argv)
}

/// Go's `gitAtLeast(version, major, minor)`.
pub fn git_at_least(version: &str, major: i32, minor: i32) -> bool {
    let f: Vec<&str> = version.split_whitespace().collect();
    if f.len() < 3 {
        return false;
    }
    let parts: Vec<&str> = f[2].split('.').collect();
    if parts.len() < 2 {
        return false;
    }
    let ma: i32 = parts[0].parse().unwrap_or(0);
    let mi: i32 = parts[1].parse().unwrap_or(0);
    ma > major || (ma == major && mi >= minor)
}

/// Go's `firstLineOf(s)`.
pub fn first_line_of(s: &str) -> &str {
    let s = s.trim();
    match s.find('\n') {
        Some(i) => &s[..i],
        None => s,
    }
}

/// Go's `envPrefix(env)`.
pub fn env_prefix(env: &[String]) -> String {
    let mut b = String::new();
    for kv in env {
        if let Some((k, v)) = kv.split_once('=') {
            if k != "PATH" {
                b.push_str(k);
                b.push('=');
                b.push_str(&sb_hosts::quote(v));
                b.push(' ');
            }
        }
    }
    b
}

/// Go's `failedRows(rows)`.
pub fn failed_rows(rows: &[ProbeRow]) -> Vec<ProbeRow> {
    rows.iter().filter(|r| !r.ok).cloned().collect()
}

/// Go's `logoutScript`.
pub const LOGOUT_SCRIPT: &str = r#"k=$(busctl get-property org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager KillUserProcesses 2>/dev/null)
l=$(loginctl show-user "$(id -un)" -p Linger --value 2>/dev/null)
printf '%s|%s' "$k" "$l""#;

/// Go's `logoutRow(out)`.
pub fn logout_row(out: &str) -> Option<ProbeRow> {
    let (kill, linger) = out.trim().split_once('|').unwrap_or((out.trim(), ""));
    if !kill.contains("true") || linger.trim() == "yes" {
        return None;
    }
    Some(ProbeRow {
        what: "Survives logout".into(),
        found: "logind ends your processes at logout and you do not linger, so sessions end when the connection closes".into(),
        fix: "loginctl enable-linger".into(),
        ok: false,
        install: String::new(),
    })
}

/// Go's `(h *Hub) sessionsOn(on string) int`.
pub fn sessions_on(hub: &Arc<Hub>, on: &str) -> usize {
    hub.agents()
        .iter()
        .filter(|a| {
            a.snapshot().meta.host == on
                && a.proc().is_some_and(|p| p.hp.get().is_some_and(|hp| hp.pid() != 0))
        })
        .count()
}

/// Go's `(h *Hub) volumeRows(ctx, hh, info)`.
pub fn volume_rows(ctx: &Ctx, hh: &dyn Host, info: &Info, claude_config_dir: &str) -> Vec<ProbeRow> {
    let Ok(out) = sb_hosts::output(
        ctx,
        hh,
        Cmd {
            argv: vec!["sh".into(), "-c".into(), r#"cat /proc/self/mountinfo | awk '{print $5}'"#.into()],
            ..Default::default()
        },
    ) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out);
    let mounts: Vec<&str> = text.split_whitespace().collect();
    let on_volume = |p: &str| -> bool {
        mounts.iter().any(|&m| {
            m != "/" && (p == m || p.starts_with(&format!("{}/", m.trim_end_matches('/'))))
        })
    };
    let mut rows = Vec::new();
    for (what, path) in [
        ("Claude login and transcripts", claude_config_dir.to_string()),
        ("Worktrees and the helper", format!("{}/switchboard", info.data)),
    ] {
        if on_volume(&path) {
            rows.push(ProbeRow {
                what: what.into(),
                found: format!("{path} is on a volume"),
                ok: true,
                ..Default::default()
            });
        } else {
            rows.push(ProbeRow {
                what: what.into(),
                found: format!("{path} is not on a volume and is lost with the container"),
                fix: "mount a named volume there".into(),
                ok: false,
                ..Default::default()
            });
        }
    }
    rows
}

fn format_load(l: &sb_hosts::Load) -> String {
    if l.cores <= 0 {
        return String::new();
    }
    let mut s = format!("load {:.1} of {} cores", l.load1, l.cores);
    if l.mem_free > 0 {
        s.push_str(&format!(", {}% mem free", l.mem_free));
    }
    s
}

/// Go's `(h *Hub) probeHost(on string) []probeRow`.
#[allow(clippy::too_many_arguments)]
pub fn probe_host(
    hub: &Arc<Hub>,
    on: &str,
    hh: &dyn Host,
    is_helper: bool,
    ready_err: Option<String>,
    claude_config_dir: &str,
    unfetched: impl Fn(&Meta) -> String,
) -> Vec<ProbeRow> {
    let ctx = Ctx::background().with_timeout(Duration::from_secs(120));
    let settings = hub.settings();
    let c = settings.host(on).cloned().unwrap_or_default();
    let mut rows = Vec::new();

    if let Some(err) = ready_err {
        let fix = match c.kind.as_str() {
            "docker" => sb_hosts::line(&["docker".into(), "start".into(), c.container.clone()]),
            "devcontainer" => sb_hosts::line(&[
                "devcontainer".into(),
                "up".into(),
                "--workspace-folder".into(),
                c.folder.clone(),
            ]),
            _ => ssh_terminal(on, ""),
        };
        return vec![ProbeRow { what: "Reachable".into(), found: err, fix, ok: false, install: String::new() }];
    }

    rows.push(ProbeRow { what: "Reachable".into(), found: "yes".into(), ok: true, ..Default::default() });
    let info = hh.info(&ctx).unwrap_or_default();
    let mut sys = format!("{}/{}, {} cores", info.os, info.arch, info.cores);
    if let Ok(l) = hh.load(&ctx) {
        let ls = format_load(&l);
        if !ls.is_empty() {
            sys.push_str(", ");
            sys.push_str(&ls);
        }
    }
    rows.push(ProbeRow { what: "Machine".into(), found: sys, ok: true, ..Default::default() });
    rows.push(ProbeRow {
        what: "Suggested cap".into(),
        found: format!("{} sessions, from its cores", (info.cores / 2).max(2)),
        ok: true,
        ..Default::default()
    });

    let run = |script: &str, env: &[String]| -> (String, bool) {
        let res = hh.run(
            &ctx,
            Cmd {
                argv: vec!["sh".into(), "-c".into(), script.into()],
                env: env.to_vec(),
                timeout: Duration::from_secs(60),
                ..Default::default()
            },
        );
        match res {
            Ok(r) => {
                let mut combined = String::from_utf8_lossy(&r.out).into_owned();
                combined.push_str(&String::from_utf8_lossy(&r.err));
                (combined.trim().to_string(), r.code == 0)
            }
            Err(e) => (e.to_string(), false),
        }
    };

    let (git_out, git_ok) = run("git --version", &[]);
    if git_ok {
        let mut row = ProbeRow { what: "git".into(), found: git_out.clone(), ok: true, ..Default::default() };
        if !git_at_least(&git_out, 2, 40) {
            row.ok = false;
            row.found.push_str("; merge conflict flags and upstream aware diffs need git 2.40");
            row.fix = "upgrade git on the host".into();
        }
        rows.push(row);
    } else {
        rows.push(ProbeRow {
            what: "git".into(),
            found: "not installed".into(),
            fix: "install git on the host".into(),
            ok: false,
            install: String::new(),
        });
    }

    let mut accounts = vec![Account::default()];
    accounts.extend(c.accounts.iter().cloned());
    for acct in &accounts {
        let env = hub.account_env(on, &acct.name);
        let suffix = if acct.name.is_empty() {
            String::new()
        } else {
            format!(" ({})", acct.name)
        };
        for &p in &PROVIDERS {
            if !acct.name.is_empty() && !account_touches(acct, p) {
                continue;
            }
            let (path, found_bin) = run(&format!("command -v {p}"), &env);
            let path = if found_bin { first_line_of(&path).to_string() } else { String::new() };
            if path.is_empty() {
                if acct.name.is_empty() {
                    let cmd = install_command(p, &info.os).to_string();
                    rows.push(ProbeRow {
                        what: provider_name(p).into(),
                        found: "not installed".into(),
                        fix: cmd.clone(),
                        ok: false,
                        install: cmd,
                    });
                }
                continue;
            }
            let (ver, _) = run(&format!("{p} --version 2>&1 | head -1"), &env);
            let mut row = ProbeRow {
                what: format!("{}{suffix}", provider_name(p)),
                found: format!("{path}, {ver}"),
                ok: true,
                ..Default::default()
            };
            if let Some((check, login)) = agent_sign_in(p) {
                let (out, signed) = run(&format!("{} {check} 2>&1", sb_hosts::quote(&path)), &env);
                if !signed {
                    row.ok = false;
                    row.found.push_str("; not signed in");
                    let line = first_line_of(&out);
                    if !line.is_empty() && !line.starts_with('{') {
                        row.found.push_str(": ");
                        row.found.push_str(line);
                    }
                    row.fix = ssh_terminal(on, &format!("{}{} {login}", env_prefix(&env), sb_hosts::quote(&path)));
                }
            } else {
                row.found.push_str("; its sign in is checked when a session starts");
            }
            rows.push(row);
        }
    }

    if is_helper {
        rows.push(ProbeRow { what: "Helper".into(), found: "running".into(), ok: true, ..Default::default() });
        if info.os == "linux" {
            let (out, _) = run(LOGOUT_SCRIPT, &[]);
            if let Some(row) = logout_row(&out) {
                rows.push(row);
            }
        }
    } else {
        rows.push(ProbeRow {
            what: "Helper".into(),
            found: "plain ssh; a dropped connection ends sessions".into(),
            ok: true,
            ..Default::default()
        });
    }

    let (ps_out, ps_ok) = run(
        r#"ps -A -o args= | grep -E '^(claude|codex|gemini)( |$)|/(claude|codex|gemini)( |$)' | grep -v grep | wc -l"#,
        &[],
    );
    if ps_ok {
        let n: usize = ps_out.trim().parse().unwrap_or(0);
        let mine = sessions_on(hub, on);
        if n > mine {
            rows.push(ProbeRow {
                what: "Leftover agents".into(),
                found: format!("{n} agent processes run there, {mine} of them Switchboard's"),
                fix: "check them with ps on the host".into(),
                ok: false,
                install: String::new(),
            });
        }
    }

    if c.kind == "docker" || c.kind == "devcontainer" {
        rows.extend(volume_rows(&ctx, hh, &info, claude_config_dir));
    }

    for a in hub.agents() {
        let m = a.snapshot().meta;
        if m.host == on {
            let u = unfetched(&m);
            if !u.is_empty() {
                rows.push(ProbeRow {
                    what: format!("Work only on {on}"),
                    found: format!("{}: {u}", m.title),
                    fix: format!("Fetch its branch to {HERE}, in Commands"),
                    ok: false,
                    install: String::new(),
                });
            }
        }
    }
    rows
}

/// Go's `(h *Hub) runInstall(on, cmd)`.
pub fn run_install(hh: &dyn Host, cmd: &str) -> anyhow::Result<String> {
    let ctx = Ctx::background().with_timeout(Duration::from_secs(15 * 60));
    let r = hh.run(
        &ctx,
        Cmd {
            argv: vec!["sh".into(), "-c".into(), cmd.into()],
            timeout: Duration::from_secs(15 * 60),
            ..Default::default()
        },
    )?;
    let mut raw = String::from_utf8_lossy(&r.out).into_owned();
    raw.push_str(&String::from_utf8_lossy(&r.err));
    let mut out = sb_hosts::redact(&raw).trim().to_string();
    let lines: Vec<&str> = out.split('\n').collect();
    if lines.len() > 12 {
        out = lines[lines.len() - 12..].join("\n");
    }
    if r.code != 0 {
        anyhow::bail!("the install exited with status {}:\n{out}", r.code);
    }
    Ok(format!("Installed. Test the host again to check it.\n{out}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn git_at_least_parses_versions() {
        assert!(git_at_least("git version 2.40.0", 2, 40));
        assert!(git_at_least("git version 2.45.1 (Apple Git-154)", 2, 40));
        assert!(git_at_least("git version 3.0.0", 2, 40));
        assert!(!git_at_least("git version 2.39.3", 2, 40));
        assert!(!git_at_least("git version", 2, 40));
    }

    #[test]
    fn first_line_and_env_prefix() {
        assert_eq!(first_line_of("  first\nsecond\n"), "first");
        assert_eq!(first_line_of("only"), "only");
        let env = vec!["PATH=/usr/bin".into(), "FOO=bar baz".into(), "EMPTY=".into()];
        let pref = env_prefix(&env);
        assert!(!pref.contains("PATH="));
        assert!(pref.contains("FOO='bar baz' "));
        assert!(pref.contains("EMPTY='' "));
    }

    #[test]
    fn logout_row_detects_kill_without_linger() {
        assert!(logout_row("b true|yes").is_none());
        assert!(logout_row("b false|no").is_none());
        let row = logout_row("b true|no").unwrap();
        assert_eq!(row.what, "Survives logout");
        assert_eq!(row.fix, "loginctl enable-linger");
        assert!(!row.ok);
    }

    #[test]
    fn probe_host_unreachable_suggests_fix() {
        let h = Hub::new(BTreeMap::new(), "");
        h.mu.lock().settings.hosts.push(sb_core::types::HostConfig {
            name: "box".into(),
            kind: "docker".into(),
            container: "my-dev".into(),
            ..Default::default()
        });
        let rows = probe_host(&h, "box", &sb_hosts::Local::default(), false, Some("down".into()), "", |_| String::new());
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].ok);
        assert_eq!(rows[0].fix, "docker start my-dev");
        assert_eq!(failed_rows(&rows).len(), 1);
    }

    #[test]
    fn run_install_runs_and_redacts() {
        let out = run_install(&sb_hosts::Local::default(), "echo ok").unwrap();
        assert!(out.starts_with("Installed. Test the host again to check it."));
        assert!(out.contains("ok"));
        assert!(run_install(&sb_hosts::Local::default(), "exit 7").is_err());
    }
}
