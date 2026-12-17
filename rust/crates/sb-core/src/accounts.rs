//! Accounts: named sets of env vars (a Claude config folder, a CODEX_HOME) that give a session
//! a different login, and picking the account with the most usage left. Port of
//! account_room.go plus the account helpers in hosts.go and probe.go whose test is
//! accounts_test.go. Settings/Hub wrappers come once core-A's types land.

use std::sync::OnceLock;

use regex::Regex;

pub use crate::types::Account;

/// The name the default (no-env) account shows as.
pub const DEFAULT_ACCOUNT: &str = "default";

/// The variable that moves each provider's login and history.
pub fn account_config_var(provider: &str) -> Option<&'static str> {
    match provider {
        "claude" => Some("CLAUDE_CONFIG_DIR"),
        "codex" => Some("CODEX_HOME"),
        "gemini" => Some("GEMINI_CLI_HOME"),
        _ => None,
    }
}

const ACCOUNT_CONFIG_VARS: [&str; 3] = ["CLAUDE_CONFIG_DIR", "CODEX_HOME", "GEMINI_CLI_HOME"];

/// Whether an account changes `provider`'s login: it sets that provider's folder, or sets
/// no provider's folder at all.
pub fn account_touches(a: &Account, provider: &str) -> bool {
    let any = ACCOUNT_CONFIG_VARS.iter().any(|v| a.env.contains_key(*v));
    let mine = account_config_var(provider).is_some_and(|v| a.env.contains_key(v));
    mine || !any
}

/// The account named `name` in `list`; the default account ("") is never in a list.
pub fn find_account<'a>(list: &'a [Account], name: &str) -> Option<&'a Account> {
    if name.is_empty() {
        return None;
    }
    list.iter().find(|a| a.name == name)
}

/// Whether account `name` (from `list`) has its own reading for `provider`. Port of
/// Settings.covers on the host's account list.
pub fn covers(list: &[Account], name: &str, provider: &str) -> bool {
    find_account(list, name).map_or(true, |a| account_touches(a, provider))
}

/// Whether a limits key names an account that covers its provider. `accounts_on` gives a
/// host's account list ("" for this machine). Port of Settings.coversKey.
pub fn covers_key<'a>(key: &str, accounts_on: impl Fn(&str) -> &'a [Account]) -> bool {
    let Some((p, rest)) = key.split_once('@') else { return true };
    let (on, name) = rest.split_once('/').unwrap_or((rest, ""));
    covers(accounts_on(on), name, p)
}

/// An account name as given: "" for the default (empty or "default"), and whether it exists.
pub fn resolve_account(list: &[Account], name: &str) -> (String, bool) {
    if name.is_empty() || name.eq_ignore_ascii_case(DEFAULT_ACCOUNT) {
        return (String::new(), true);
    }
    (name.to_string(), find_account(list, name).is_some())
}

/// The account's env as sorted `K=V`, with `~` paths expanded by `home` for the host.
pub fn account_env(list: &[Account], name: &str, mut home: impl FnMut(&str) -> String) -> Vec<String> {
    let Some(a) = find_account(list, name) else { return vec![] };
    a.env
        .iter()
        .map(|(k, v)| {
            let v = if v.starts_with('~') { home(v) } else { v.clone() };
            format!("{k}={v}")
        })
        .collect()
}

/// The limits/logins key for a provider on a host and account: the bare provider for this
/// machine's default account, else `provider@host/account`.
pub fn account_key(provider: &str, host: &str, account: &str) -> String {
    let p = if provider.is_empty() { "claude" } else { provider };
    if host.is_empty() && account.is_empty() {
        return p.to_string();
    }
    format!("{p}@{host}/{account}")
}

fn env_name() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").unwrap())
}

fn secretish() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)^(sk-|ghp_|gho_|github_pat_|xox[bp]-|AKIA)|^[A-Za-z0-9+/_=-]{40,}$").unwrap())
}

/// Refuses an account without a name, or one that would store a secret in Switchboard.
pub fn check_account(a: &Account) -> anyhow::Result<()> {
    if a.name.trim().is_empty() {
        anyhow::bail!("an account needs a name");
    }
    for (k, v) in &a.env {
        if !env_name().is_match(k) {
            anyhow::bail!("{} is not a variable name", crate::effort::go_quote(k));
        }
        let up = k.to_uppercase();
        if ["TOKEN", "KEY", "SECRET", "PASSWORD"].iter().any(|w| up.contains(w)) {
            anyhow::bail!("{k} holds a secret; set it in the host's shell profile, not in Switchboard");
        }
        if secretish().is_match(v) && !v.starts_with('/') && !v.starts_with('~') {
            anyhow::bail!("the value of {k} looks like a token; set secrets in the shell profile, not in Switchboard");
        }
    }
    Ok(())
}

pub fn account_names_of(list: &[Account]) -> Vec<String> {
    list.iter().map(|a| a.name.clone()).collect()
}

/// "Default" for the default account.
pub fn account_label(name: &str) -> &str {
    if name.is_empty() {
        "Default"
    } else {
        name
    }
}

/// Go's expandHome for this machine: `~` becomes the home folder, then the path is cleaned.
pub fn expand_home(p: &str) -> String {
    let p = match p.strip_prefix('~') {
        Some(rest) => format!("{}{}", crate::providers::home_dir().unwrap_or_default().display(), rest),
        None => p.to_string(),
    };
    clean_path(&p)
}

/// Go's filepath.Clean for slash paths.
pub fn clean_path(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let rooted = p.starts_with('/');
    let mut out: Vec<&str> = vec![];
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
            _ => out.push(part),
        }
    }
    let joined = out.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".into(),
        (false, false) => joined,
    }
}

/// How much usage an account has left.
#[derive(Clone, Debug, PartialEq)]
pub struct AccountRoom {
    pub name: String,
    /// what is left under the tighter of the two limits; -1 when never read
    pub room: f64,
}

/// Room left under the tighter window of a reading; -1 when there is no reading.
/// Port of roomOf on Limits' fields (`ok` = the key had a reading).
pub fn room_of(ok: bool, has_five: bool, five: f64, has_week: bool, week: f64) -> f64 {
    if !ok || !has_five && !has_week {
        return -1.0;
    }
    let mut used = if has_five { five } else { 0.0 };
    if has_week {
        used = used.max(week);
    }
    100.0 - used
}

/// The account with the most room; the first on a tie.
pub fn best_room(list: &[AccountRoom]) -> Option<AccountRoom> {
    let mut best = list.first()?;
    for r in &list[1..] {
        if r.room > best.room {
            best = r;
        }
    }
    Some(best.clone())
}

impl crate::types::Settings {
    /// Go `Settings.covers`.
    pub fn covers(&self, on: &str, name: &str, provider: &str) -> bool {
        covers(self.accounts_on(on), name, provider)
    }

    /// Go `Settings.coversKey`.
    pub fn covers_key(&self, key: &str) -> bool {
        covers_key(key, |on| self.accounts_on(on))
    }

    /// Go `Settings.resolveAccount`.
    pub fn resolve_account(&self, on: &str, name: &str) -> (String, bool) {
        resolve_account(self.accounts_on(on), name)
    }

    /// Go `Settings.accountEnv`. `~` values are expanded with `remote_home(on, value)`;
    /// for this machine pass [`expand_home`] through [`local_or`].
    pub fn account_env_with(&self, on: &str, name: &str, remote_home: impl Fn(&str, &str) -> String) -> Vec<String> {
        account_env(self.accounts_on(on), name, |v| remote_home(on, v))
    }
}

/// Go `remoteHome` for this machine, deferring to `remote` for a host.
pub fn local_or(remote: impl Fn(&str, &str) -> String) -> impl Fn(&str, &str) -> String {
    move |on: &str, v: &str| if on.is_empty() { expand_home(v) } else { remote(on, v) }
}

impl crate::types::Limits {
    /// Go `roomOf(l, true)`.
    pub fn room(&self) -> f64 {
        room_of(true, self.has_five, self.five, self.has_week, self.week)
    }
}

impl crate::hub::Hub {
    /// Go `Settings.accountEnv` as the hub resolves it, expanding `~` via `remote_home`.
    pub fn account_env(&self, on: &str, name: &str) -> Vec<String> {
        self.settings().account_env_with(on, name, |h, v| crate::place::remote_home(self, h, v))
    }

    /// Go `accountRooms`: the room left on each of a host's accounts for `provider`, the
    /// default account first.
    pub fn account_rooms(&self, on: &str, provider: &str) -> Vec<AccountRoom> {
        let all = self.limits();
        let set = self.settings();
        let mut names = vec![String::new()];
        names.extend(account_names_of(set.accounts_on(on)));
        names
            .into_iter()
            .map(|n| {
                let l = all.get(&account_key(provider, on, &n));
                let room = l.map_or(-1.0, |l| l.room());
                AccountRoom { name: n, room }
            })
            .collect()
    }

    /// Go `Hub.roomElsewhere(a)`: only claude keeps its whole conversation in one file
    /// Switchboard can find.
    pub fn room_elsewhere(&self, a: &std::sync::Arc<crate::agent::Agent>) -> Option<AccountRoom> {
        let s = a.snapshot();
        if s.state != crate::types::State::Waiting
            || s.meta.cloud.is_some()
            || crate::providers::provider_or_claude(&s.meta.provider) != "claude"
            || std::sync::Arc::ptr_eq(a, &self.dispatcher)
        {
            return None;
        }
        let list: Vec<AccountRoom> = self
            .account_rooms(&s.meta.host, "claude")
            .into_iter()
            .filter(|r| r.name != s.meta.account && r.room > 0.0)
            .collect();
        best_room(&list)
    }

    /// Copies a Claude session's transcript to account `to` and updates `a.meta` + notes.
    /// Called by [`Hub::move_account`] before halting and sending the resume note.
    pub fn move_account_transcript(&self, a: &std::sync::Arc<crate::agent::Agent>, to: &str) -> anyhow::Result<()> {
        let m = a.snapshot().meta;
        let mut next = m.clone();
        next.account = to.to_string();
        let from = claude_config_dir(Some(self), &m);
        let dest = claude_config_dir(Some(self), &next);
        if from == dest {
            anyhow::bail!("both accounts use the same Claude folder");
        }
        if m.host.is_empty() {
            let cwd = sb_repo::real_path(std::path::Path::new(&m.cwd));
            let cwd_s = cwd.to_string_lossy();
            let src = claude_project_dir_in(&from, &cwd_s).join(format!("{}.jsonl", m.id));
            let dst = claude_project_dir_in(&dest, &cwd_s).join(format!("{}.jsonl", m.id));
            let b = std::fs::read(&src)?;
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
                }
            }
            std::fs::write(&dst, &b)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o600));
            }
        } else {
            let Some(host) = self.hosts().host_for(&m.host) else {
                anyhow::bail!("{} is not connected", m.host);
            };
            let ctx = sb_hosts::Ctx::background().with_timeout(std::time::Duration::from_secs(120));
            let cwd = host.real_path(&ctx, &m.cwd).unwrap_or_else(|_| clean_path(&m.cwd));
            let dir = claude_project_dir_on(&dest, &cwd);
            host.mkdir_all(&ctx, &dir, 0o700)?;
            let src = format!("{}/{}.jsonl", claude_project_dir_on(&from, &cwd), m.id);
            let dst = format!("{dir}/{}.jsonl", m.id);
            host.copy_file(&ctx, &src, &dst)?;
        }
        {
            let mut i = a.mu.lock();
            i.meta.account = to.to_string();
            i.meta.resume_at = crate::time::GoTime::zero();
            i.add_entry(crate::types::Entry {
                kind: crate::types::EntryKind::Note,
                text: format!("Moved to the {} account", account_label(to)),
                ..Default::default()
            });
        }
        self.save();
        Ok(())
    }

    /// Go `Hub.moveAccount(a, to)`.
    pub fn move_account(self: &std::sync::Arc<Self>, a: &std::sync::Arc<crate::agent::Agent>, to: &str) -> anyhow::Result<()> {
        self.move_account_transcript(a, to)?;
        a.release();
        a.send_from(
            "[switchboard] The session moved to another account that has room. Carry on where you left off.",
            "switchboard",
        );
        Ok(())
    }
}

fn slug_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"[^a-zA-Z0-9]").unwrap())
}

/// Go `claudeProjectDirIn(conf, realCwd)`.
pub fn claude_project_dir_in(conf: &str, real_cwd: &str) -> std::path::PathBuf {
    std::path::Path::new(conf).join("projects").join(slug_re().replace_all(real_cwd, "-").as_ref())
}

/// Go `claudeProjectDirOn(conf, realCwd)`.
pub fn claude_project_dir_on(conf: &str, real_cwd: &str) -> String {
    format!("{}/projects/{}", conf.trim_end_matches('/'), slug_re().replace_all(real_cwd, "-"))
}

/// Go `claudeConfigDir(h, m)` with injectable env/home for deterministic tests.
pub fn claude_config_dir_with(
    h: Option<&crate::hub::Hub>,
    m: &crate::types::Meta,
    env_dir: Option<&str>,
    home: &str,
) -> String {
    if let Some(hub) = h {
        let env = hub.settings().account_env_with(&m.host, &m.account, |on, v| {
            if on.is_empty() {
                if let Some(rest) = v.strip_prefix('~') {
                    clean_path(&format!("{home}{rest}"))
                } else {
                    clean_path(v)
                }
            } else {
                crate::place::remote_home(hub, on, v)
            }
        });
        for kv in env {
            if let Some(v) = kv.strip_prefix("CLAUDE_CONFIG_DIR=") {
                if !v.is_empty() {
                    return v.to_string();
                }
            }
        }
    }
    if m.host.is_empty() {
        if let Some(d) = env_dir.filter(|d| !d.is_empty()) {
            return if let Some(rest) = d.strip_prefix('~') {
                clean_path(&format!("{home}{rest}"))
            } else {
                clean_path(d)
            };
        }
        return std::path::Path::new(home).join(".claude").to_string_lossy().into_owned();
    }
    if let Some(hub) = h {
        return crate::place::remote_home(hub, &m.host, "~/.claude");
    }
    "~/.claude".into()
}

/// Go `claudeConfigDir(h, m)`.
pub fn claude_config_dir(h: Option<&crate::hub::Hub>, m: &crate::types::Meta) -> String {
    let env_dir = std::env::var("CLAUDE_CONFIG_DIR").ok();
    let home = crate::providers::home_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    claude_config_dir_with(h, m, env_dir.as_deref(), &home)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acct(name: &str, env: &[(&str, &str)]) -> Account {
        Account { name: name.into(), env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }
    }

    #[test]
    fn an_account_refuses_tokens() {
        for a in [
            acct("x", &[("ANTHROPIC_API_KEY", "abc")]),
            acct("x", &[("FOO", "sk-ant-oat01-abc")]),
            acct("", &[("CLAUDE_CONFIG_DIR", "~/.c")]),
        ] {
            assert!(check_account(&a).is_err(), "accepted {a:?}");
        }
        check_account(&acct("work", &[("CLAUDE_CONFIG_DIR", "~/.claude-work"), ("CODEX_HOME", "/home/u/.codex-2")])).unwrap();
    }

    #[test]
    fn a_long_config_folder_is_not_taken_for_a_token() {
        for dir in ["/Users/philip/Library/ClaudeAccounts/work", "/home/philip/accounts/claude-config-work", "~/a/very/long/folder/name/for/claude/work"] {
            assert!(check_account(&acct("work", &[("CLAUDE_CONFIG_DIR", dir)])).is_ok(), "{dir}");
        }
        assert!(check_account(&acct("work", &[("CLAUDE_CONFIG_DIR", "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGH")])).is_err(), "a 44 character token was taken");
    }

    #[test]
    fn an_accounts_home_relative_folder_reaches_the_agent_expanded() {
        let list = [acct("work", &[("CLAUDE_CONFIG_DIR", "~/.claude-work")])];
        let env = account_env(&list, "work", |v| v.replacen('~', "/home/arthur", 1));
        assert_eq!(env, ["CLAUDE_CONFIG_DIR=/home/arthur/.claude-work"]);
        assert!(account_env(&list, "", |v| v.into()).is_empty());
    }

    // The key half of TestClaudeHistoryIsReadFromTheAccountsConfigFolder.
    #[test]
    fn two_accounts_do_not_share_one_limits_row() {
        assert_ne!(account_key("", "", "work"), account_key("", "", ""));
        assert_eq!(account_key("", "", ""), "claude");
        assert_eq!(account_key("codex", "box", ""), "codex@box/");
    }

    // The coverage half of TestUsageSkipsAgentsAnAccountDoesNotCover.
    #[test]
    fn usage_skips_agents_an_account_does_not_cover() {
        let list = vec![acct("work2", &[("CLAUDE_CONFIG_DIR", "~/.claude-work2")])];
        let on = |_: &str| list.as_slice();
        assert!(!covers_key("codex@/work2", on), "work2 sets only the Claude folder but shows Codex usage");
        for k in ["codex", "claude", "claude@/work2"] {
            assert!(covers_key(k, on), "{k} is missing");
        }
        let rooms: Vec<AccountRoom> = ["", "work2"].iter().map(|n| AccountRoom { name: n.to_string(), room: room_of(false, false, 0.0, false, 0.0) }).collect();
        assert_eq!(rooms[1].room, -1.0);
        assert!(covers(&[acct("plain", &[("PATH", "/x")])], "plain", "gemini"), "an account with no folder covers every agent");
    }

    #[test]
    fn the_account_with_the_most_room_wins() {
        assert_eq!(room_of(true, true, 80.0, true, 30.0), 20.0);
        assert_eq!(room_of(true, false, 0.0, true, 30.0), 70.0);
        let list = vec![
            AccountRoom { name: "".into(), room: 20.0 },
            AccountRoom { name: "a".into(), room: 50.0 },
            AccountRoom { name: "b".into(), room: 50.0 },
        ];
        assert_eq!(best_room(&list).unwrap().name, "a");
        assert!(best_room(&[]).is_none());
        assert_eq!(resolve_account(&[], "Default"), (String::new(), true));
        assert_eq!(resolve_account(&[], "x"), ("x".to_string(), false));
        assert_eq!(clean_path("/a/b/../c/"), "/a/c");
        assert_eq!(account_label(""), "Default");
    }

    // Port of accounts_test.go TestClaudeHistoryIsReadFromTheAccountsConfigFolder (dir resolution & key).
    #[test]
    fn claude_history_is_read_from_the_accounts_config_folder() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_string_lossy().into_owned();
        let own = dir.path().join(".claude-own").to_string_lossy().into_owned();
        let h = crate::hub::Hub::new(Default::default(), "");
        h.mu.lock().settings.accounts = vec![acct("work", &[("CLAUDE_CONFIG_DIR", "~/.claude-work")])];
        assert_eq!(
            claude_config_dir_with(Some(&h), &crate::types::Meta::default(), Some(&own), &home),
            own
        );
        assert_eq!(
            claude_config_dir_with(
                Some(&h),
                &crate::types::Meta { account: "work".into(), ..Default::default() },
                Some(&own),
                &home,
            ),
            dir.path().join(".claude-work").to_string_lossy()
        );
        assert_eq!(
            claude_config_dir_with(Some(&h), &crate::types::Meta::default(), Some(""), &home),
            dir.path().join(".claude").to_string_lossy()
        );
        assert_ne!(account_key("", "", "work"), account_key("", "", ""));
    }

    #[test]
    fn room_elsewhere_picks_best_claude_account_and_moves_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let c1 = dir.path().join("c1");
        let c2 = dir.path().join("c2");
        let cwd = dir.path().join("proj");
        std::fs::create_dir_all(&cwd).unwrap();
        let h = crate::hub::Hub::new(Default::default(), "");
        h.mu.lock().settings.accounts = vec![
            acct("a", &[("CLAUDE_CONFIG_DIR", c1.to_str().unwrap())]),
            acct("b", &[("CLAUDE_CONFIG_DIR", c2.to_str().unwrap())]),
        ];
        h.set_limits(&account_key("claude", "", "a"), |l| {
            l.has_five = true;
            l.five = 100.0;
        });
        h.set_limits(&account_key("claude", "", "b"), |l| {
            l.has_five = true;
            l.five = 20.0;
        });
        let a = crate::agent::Agent::new(
            std::sync::Arc::downgrade(&h),
            crate::types::Meta {
                id: "sess1".into(),
                cwd: cwd.to_string_lossy().into_owned(),
                account: "a".into(),
                ..Default::default()
            },
        );
        a.mu.lock().state = crate::types::State::Waiting;
        let pick = h.room_elsewhere(&a).expect("should find account b");
        assert_eq!(pick.name, "b");
        assert_eq!(pick.room, 80.0);

        let real_cwd = sb_repo::real_path(&cwd);
        let src_dir = claude_project_dir_in(c1.to_str().unwrap(), &real_cwd.to_string_lossy());
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("sess1.jsonl"), b"{\"type\":\"user\"}\n").unwrap();

        h.move_account_transcript(&a, "b").unwrap();
        assert_eq!(a.snapshot().meta.account, "b");
        let dst = claude_project_dir_in(c2.to_str().unwrap(), &real_cwd.to_string_lossy()).join("sess1.jsonl");
        assert_eq!(std::fs::read_to_string(dst).unwrap(), "{\"type\":\"user\"}\n");
        assert!(h.move_account_transcript(&a, "b").is_err(), "same account refused");
    }
}
