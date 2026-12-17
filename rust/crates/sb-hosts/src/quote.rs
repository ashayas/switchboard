//! POSIX shell quoting and script building (port of `host/quote.go`).

use std::collections::HashSet;
use std::sync::OnceLock;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;

/// Go `host.Quote`: quotes `s` for any POSIX shell (and zsh, where a leading `=` expands).
pub fn quote(s: &str) -> String {
    if s.is_empty() {
        return "''".into();
    }
    let safe = s
        .chars()
        .all(|r| r.is_ascii_alphanumeric() || "@%_+=:,./-".contains(r));
    let first = s.as_bytes()[0];
    if safe && first != b'-' && first != b'=' {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Go `host.Join`: quotes every word and joins them with spaces.
pub fn join<S: AsRef<str>>(argv: &[S]) -> String {
    argv.iter()
        .map(|a| quote(a.as_ref()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Go `host.Line`: like [`join`] but keeps plain `-flags` readable for a command shown to people.
pub fn line<S: AsRef<str>>(argv: &[S]) -> String {
    argv.iter()
        .map(|a| {
            let a = a.as_ref();
            if a.len() > 1 && a.as_bytes()[0] == b'-' && quote(&a[1..]) == a[1..] {
                a.to_string()
            } else {
                quote(a)
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Go `host.Wrap`: wraps a script so it runs unchanged whatever the remote login shell is.
pub fn wrap(script: &str) -> String {
    let b = STANDARD.encode(script.as_bytes());
    format!(
        r#"exec sh -c 'b={b}; s=$(printf %s "$b" | base64 -D 2>/dev/null) || s=$(printf %s "$b" | base64 -d); eval "$s"'"#
    )
}

/// Alias of [`quote`].
pub fn sh_quote(s: &str) -> String {
    quote(s)
}

/// Alias of [`join`].
pub fn sh_join<S: AsRef<str>>(argv: &[S]) -> String {
    join(argv)
}

/// Alias of [`wrap`].
pub fn sh_script(script: &str) -> String {
    wrap(script)
}

/// Go `execLine`: the shell lines that start `argv` in `dir` with `env`, the login `path`,
/// optional `nice` and an optional login environment file sourced first.
pub fn exec_line<S: AsRef<str>, E: AsRef<str>>(
    dir: &str,
    env: &[E],
    path: &str,
    low: bool,
    argv: &[S],
    env_file: &str,
) -> String {
    let mut b = String::new();
    if !env_file.is_empty() {
        let q = quote(env_file);
        b.push_str(&format!("[ -r {q} ] && . {q}\n"));
    }
    if !dir.is_empty() {
        b.push_str(&format!("cd -- {} || exit 125\n", quote(dir)));
    }
    b.push_str("exec env");
    if !path.is_empty() {
        b.push_str(&format!(" PATH={}", quote(path)));
    }
    for e in env {
        b.push(' ');
        b.push_str(&quote(e.as_ref()));
    }
    if low {
        b.push_str(" nice -n 10");
    }
    b.push(' ');
    b.push_str(&join(argv));
    b.push('\n');
    b
}

fn skip_env() -> &'static HashSet<&'static str> {
    static SKIP: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SKIP.get_or_init(|| {
        [
            "PWD",
            "OLDPWD",
            "SHLVL",
            "_",
            "PS1",
            "PS2",
            "PS4",
            "TERM",
            "COLUMNS",
            "LINES",
            "SHELL_SESSION_ID",
            "TMUX",
            "TMUX_PANE",
        ]
        .into_iter()
        .collect()
    })
}

/// Go `host.LoginEnv`: parses `env` output from a login shell, keeping multi-line values,
/// dropping exported bash functions and per-session variables.
pub fn login_env(out: &str) -> Vec<String> {
    let mut vars: Vec<String> = Vec::new();
    let mut skipping = false;
    for line in out.trim_end_matches('\n').split('\n') {
        let cut = line.split_once('=').map(|(k, _)| k);
        match cut {
            Some(k) if valid_name(k) => {
                vars.push(line.to_string());
                skipping = false;
            }
            Some(k) if valid_name(k.strip_suffix("%%").unwrap_or(k)) => skipping = true,
            _ => {
                if !skipping {
                    if let Some(last) = vars.last_mut() {
                        last.push('\n');
                        last.push_str(line);
                    }
                }
            }
        }
    }
    vars.into_iter()
        .filter(|kv| {
            let k = kv.split_once('=').map_or(kv.as_str(), |(k, _)| k);
            !skip_env().contains(k) && !k.starts_with("SSH_") && !k.starts_with("BASH_FUNC_")
        })
        .collect()
}

/// Go `validName`: a shell variable name.
pub fn valid_name(k: &str) -> bool {
    let Some(&first) = k.as_bytes().first() else {
        return false;
    };
    if first.is_ascii_digit() {
        return false;
    }
    k.chars().all(|r| r == '_' || r.is_ascii_alphanumeric())
}

/// Go `host.EnvFile`: a sourceable file that exports each valid `KEY=value`.
pub fn env_file<S: AsRef<str>>(env: &[S]) -> String {
    let mut b = String::new();
    for kv in env {
        if let Some((k, v)) = kv.as_ref().split_once('=') {
            if valid_name(k) {
                b.push_str(&format!("export {k}={}\n", quote(v)));
            }
        }
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    // quote_test.go
    #[test]
    fn a_word_starting_with_equals_is_quoted_for_zsh() {
        assert_eq!(quote("=ls"), "'=ls'");
        assert_eq!(quote("a=b"), "a=b");
    }

    // ssh_test.go: TestQuoteSurvivesShellsAndLeadingDashes
    #[test]
    fn quote_survives_shells_and_leading_dashes() {
        for s in [
            "plain",
            "with space",
            "it's",
            "-n",
            "a\nb",
            "$HOME",
            "`x`",
            "",
            r"back\slash",
            "ü",
        ] {
            let out = Command::new("sh")
                .arg("-c")
                .arg(format!("printf %s {}", quote(s)))
                .output()
                .unwrap();
            assert!(out.status.success());
            assert_eq!(String::from_utf8_lossy(&out.stdout), s, "quote({s:?})");
        }
    }

    // ssh_test.go: TestWrappedScriptsRunUnchangedUnderShAndZsh
    #[test]
    fn wrapped_scripts_run_unchanged_under_sh_and_zsh() {
        let script = r#"printf '%s|%s' "it's" "$((1+2))""#;
        for sh in ["sh", "zsh", "bash"] {
            let Ok(out) = Command::new(sh).arg("-c").arg(wrap(script)).output() else {
                continue;
            };
            assert!(out.status.success(), "{sh}");
            assert_eq!(String::from_utf8_lossy(&out.stdout), "it's|3", "{sh}");
        }
    }

    // ssh_test.go: TestAStartLineTakesTheLoginEnvironmentFromItsFile
    #[test]
    fn a_start_line_takes_the_login_environment_from_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("login.env");
        std::fs::write(
            &file,
            env_file(&["FOO=from login", "BAR=it's", "MULTI=a\nb", "1BAD=x"]),
        )
        .unwrap();
        let file = file.to_str().unwrap();
        let l = exec_line(
            "",
            &["BAR=from account"],
            "",
            false,
            &["sh", "-c", r#"printf '%s|%s|%s' "$FOO" "$BAR" "$MULTI""#],
            file,
        );
        let out = Command::new("/bin/sh").arg("-c").arg(&l).output().unwrap();
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "from login|from account|a\nb"
        );
        let none: [&str; 0] = [];
        let l = exec_line("", &none, "", false, &["true"], &format!("{file}.missing"));
        let out = Command::new("/bin/sh").arg("-c").arg(&l).output().unwrap();
        assert!(out.status.success(), "a missing file stopped the start: {out:?}");
    }

    // ssh_test.go: TestALoginEnvironmentWithExportedFunctionsKeepsItsVariablesIntact
    #[test]
    fn a_login_environment_with_exported_functions_keeps_its_variables_intact() {
        let out = "PATH=/usr/bin:/bin\nHOME=/home/u\nBASH_FUNC_which%%=() {  echo hi\n}\nBASH_FUNC_module%%=() {  eval x\n}\nEDITOR=vi\n_=/usr/bin/env\n";
        assert_eq!(
            login_env(out),
            vec!["PATH=/usr/bin:/bin", "HOME=/home/u", "EDITOR=vi"]
        );
    }

    // ssh_test.go: TestAWrappedScriptRunsWhereBase64DecodesOnlyWithCapitalD
    #[test]
    fn a_wrapped_script_runs_where_base64_decodes_only_with_capital_d() {
        let Ok(o) = Command::new("sh").args(["-c", "command -v base64"]).output() else {
            return;
        };
        let real = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if real.is_empty() {
            eprintln!("no base64 here");
            return;
        }
        let bin = tempfile::tempdir().unwrap();
        let fake = format!(
            "#!/bin/sh\nif [ \"$1\" = -D ]; then exec '{real}' -D; fi\necho garbage\n"
        );
        let p = bin.path().join("base64");
        std::fs::write(&p, fake).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let out = Command::new("/bin/sh")
            .arg("-c")
            .arg(wrap(r#"echo "it's fine""#))
            .env("PATH", format!("{}:/usr/bin:/bin", bin.path().display()))
            .output()
            .unwrap();
        // GNU base64 has no -D; on such systems the fake falls through to "garbage" for -d,
        // which is exactly the Go test's situation only on BSD/macOS.
        if !out.status.success() && !cfg!(target_os = "macos") {
            return;
        }
        assert!(out.status.success(), "{out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "it's fine");
    }

    #[test]
    fn line_keeps_plain_flags_and_quotes_the_rest() {
        assert_eq!(
            line(&["ssh", "-t", "-o", "A=b c", "--", "-"]),
            "ssh -t -o 'A=b c' '--' '-'"
        );
        assert_eq!(join(&["a b", "-n"]), "'a b' '-n'");
        assert!(valid_name("_A1"));
        assert!(!valid_name("1A"));
        assert!(!valid_name(""));
        assert!(!valid_name("A-B"));
    }
}
