//! Session caps, goal dollar caps and a repo's `.switchboard.json` policy. Port of caps.go.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::agent::{Agent, Snapshot};
use crate::hub::Hub;
use crate::traits::{HostCmd, HostState};
use crate::types::{Settings, State, DEFAULT_HOST_CAP};

pub const DEFAULT_SESSION_CAP: i64 = 6;
pub const POLICY_FILE: &str = ".switchboard.json";

pub const SESSION_CAP_CHOICES: [i64; 7] = [2, 3, 4, 6, 8, 10, 12];
pub const GOAL_CAP_CHOICES: [f64; 5] = [5.0, 10.0, 20.0, 50.0, 100.0];

/// The cap on running sessions here: none, the user's, or the default of six.
/// Port of Settings.sessionCap on its two fields.
pub fn session_cap(no_cap: bool, cap: i64) -> i64 {
    if no_cap {
        0
    } else if cap > 0 {
        cap
    } else {
        DEFAULT_SESSION_CAP
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PolicyWorktree {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub r#use: String,
    #[serde(skip_serializing_if = "Vec::is_empty", deserialize_with = "crate::usage::null_default")]
    pub copy: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub setup: String,
}

impl PolicyWorktree {
    pub fn is_zero(&self) -> bool {
        *self == PolicyWorktree::default()
    }
}

/// A repo's `.switchboard.json`: it can only tighten what the user allows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Policy {
    #[serde(rename = "allowedModes", skip_serializing_if = "Vec::is_empty", deserialize_with = "crate::usage::null_default")]
    pub allowed_modes: Vec<String>,
    #[serde(rename = "maxSessions", skip_serializing_if = "is_zero_i64")]
    pub max_sessions: i64,
    #[serde(rename = "goalCapUSD", skip_serializing_if = "is_zero_f64")]
    pub goal_cap_usd: f64,
    #[serde(skip_serializing_if = "PolicyWorktree::is_zero", deserialize_with = "crate::usage::null_default")]
    pub worktree: PolicyWorktree,
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}
fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

/// Go's json error text is not reproducible byte for byte; serde's message stands in.
pub fn parse_policy(path: &str, b: &[u8]) -> anyhow::Result<Policy> {
    serde_json::from_slice(b)
        .map_err(|e| anyhow::anyhow!("{path} is not valid JSON ({e}); fix it before starting a session there"))
}

/// Reads a policy file's bytes on some host. `Ok(None)` when the file does not exist.
pub trait PolicyReader: Send + Sync {
    fn read_policy(&self, on: &str, path: &str) -> std::io::Result<Option<Vec<u8>>>;
}

#[derive(Clone)]
struct PolicyRead {
    b: Option<Vec<u8>>,
    at: Instant,
}

/// Remote policy reads are cached for 30 seconds; local ones are read every time.
#[derive(Default)]
pub struct Policies {
    m: Mutex<HashMap<(String, String), PolicyRead>>,
}

pub static POLICY_CACHE: std::sync::LazyLock<Policies> = std::sync::LazyLock::new(Policies::default);

const POLICY_TTL: Duration = Duration::from_secs(30);

impl Policies {
    /// The policy bytes under `root` on `on`; `None` when there is no policy file.
    pub fn read(&self, on: &str, root: &str, remote: &dyn PolicyReader) -> std::io::Result<Option<Vec<u8>>> {
        if on.is_empty() {
            return match std::fs::read(Path::new(root).join(POLICY_FILE)) {
                Ok(b) => Ok(Some(b)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e),
            };
        }
        let key = (on.to_string(), root.to_string());
        if let Some(r) = self.m.lock().get(&key) {
            if r.at.elapsed() < POLICY_TTL {
                return Ok(r.b.clone());
            }
        }
        let path = format!("{}/{}", root.trim_end_matches('/'), POLICY_FILE);
        let b = remote.read_policy(on, &path)?;
        self.m.lock().insert(key, PolicyRead { b: b.clone(), at: Instant::now() });
        Ok(b)
    }
}

/// The policy under `root` on `on`; the empty policy when `root` is "" or has none.
pub fn read_policy(on: &str, root: &str, remote: &dyn PolicyReader) -> anyhow::Result<Policy> {
    if root.is_empty() {
        return Ok(Policy::default());
    }
    let path = Path::new(root).join(POLICY_FILE).to_string_lossy().into_owned();
    match POLICY_CACHE.read(on, root, remote) {
        Err(e) => anyhow::bail!("read {path}: {e}"),
        Ok(None) => Ok(Policy::default()),
        Ok(Some(b)) => parse_policy(&path, &b),
    }
}

/// The tighter of two caps where zero or less means no cap.
pub fn tighter<T: PartialOrd + Default + Copy>(a: T, b: T) -> T {
    let zero = T::default();
    if a <= zero {
        b
    } else if b <= zero {
        a
    } else if a < b {
        a
    } else {
        b
    }
}

/// Go `repo.NameSome`.
pub fn name_some(names: &[String], n: usize) -> String {
    sb_repo::name_some(names, n)
}

/// Says which sessions' cost is not counted against a goal cap.
pub fn uncounted(titles: &[String]) -> String {
    match titles.len() {
        0 => String::new(),
        1 => format!("1 session ({}) reports no cost and is not counted", titles[0]),
        n => format!("{} sessions ({}) report no cost and are not counted", n, name_some(titles, 3)),
    }
}

fn rank(m: &str) -> Option<i64> {
    const KNOWN: [&str; 5] = ["plan", "default", "acceptEdits", "auto", "bypassPermissions"];
    KNOWN.contains(&m).then(|| crate::start_guard::mode_rank(m) as i64)
}

/// The mode a session gets under a policy: the asked mode when allowed, else the strictest
/// allowed mode no looser than it, else the strictest allowed mode. Port of policyMode.
pub fn policy_mode_pick(allowed: &[String], mode: &str) -> String {
    let mode = if mode.is_empty() { "default" } else { mode };
    if allowed.is_empty() || allowed.iter().any(|m| m == mode) {
        return mode.to_string();
    }
    let mine = rank(mode).unwrap_or(0);
    let mut best: Option<&String> = None;
    for m in allowed {
        let Some(r) = rank(m) else { continue };
        if r > mine {
            continue;
        }
        if best.map_or(true, |b| r > rank(b).unwrap_or(0)) {
            best = Some(m);
        }
    }
    if let Some(b) = best {
        return b.clone();
    }
    // slices.MinFunc: the first of the least-ranked.
    let mut least = &allowed[0];
    for m in &allowed[1..] {
        if rank(m).unwrap_or(0) < rank(least).unwrap_or(0) {
            least = m;
        }
    }
    least.clone()
}

/// The refusal for a mode the policy does not allow, or `Ok`.
pub fn check_policy_mode(p: &Policy, root: &str, mode: &str) -> anyhow::Result<()> {
    let mode = if mode.is_empty() { "default" } else { mode };
    if !p.allowed_modes.is_empty() && !p.allowed_modes.iter().any(|m| m == mode) {
        anyhow::bail!("{POLICY_FILE} in {root} allows only {}, not {mode}", p.allowed_modes.join(", "));
    }
    Ok(())
}

/// Why a session cannot start for want of a slot, or "": the host cap from Settings first,
/// then the repo's own cap. `all` counts sessions holding a slot on the host, `here` those
/// in `root`.
pub fn slot_why(on: &str, root: &str, all: i64, here: i64, host_cap: i64, repo_cap: anyhow::Result<i64>) -> String {
    if host_cap > 0 && all >= host_cap {
        if !on.is_empty() {
            return format!("{all} of {host_cap} sessions are running on {on}, the cap set in Settings");
        }
        return format!("{all} of {host_cap} sessions are running, the cap in Settings");
    }
    let base = Path::new(root).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| root.to_string());
    match repo_cap {
        Err(e) => format!("the cap in {base}'s {POLICY_FILE} cannot be read now ({e})"),
        Ok(c) if c > 0 && here >= c => format!("{here} of {c} sessions in {base} are running, the cap in its {POLICY_FILE}"),
        Ok(_) => String::new(),
    }
}

pub fn cost_tip(unknowns: bool) -> &'static str {
    if unknowns {
        "Some sessions, including every Codex and Gemini session, report no cost, so it is not counted here or against a goal cap"
    } else {
        ""
    }
}

/// Go `spend` (agent.go): accumulated known cost and whether any session reported no cost.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spend {
    pub known: f64,
    pub some: bool,
    pub unknowns: bool,
}

impl Spend {
    pub fn add(&mut self, snap: &Snapshot) {
        if snap.cost_unknown {
            self.unknowns = true;
            return;
        }
        self.known += snap.cost;
        self.some = true;
    }

    pub fn unknown(&self) -> bool {
        self.unknowns && !self.some
    }
}

impl std::fmt::Display for Spend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.unknown() {
            return Ok(());
        }
        if self.unknowns {
            return write!(f, "${:.2}+", self.known);
        }
        write!(f, "${:.2}", self.known)
    }
}

/// Go `shownCost(s Snapshot)`.
pub fn shown_cost(s: &Snapshot) -> String {
    if s.cost_unknown || s.cost <= 0.0 {
        String::new()
    } else {
        format!("${:.2}", s.cost)
    }
}

/// Go `costLabel(s spend)`.
pub fn cost_label(s: &Spend) -> String {
    if s.unknown() {
        "Cost unknown".into()
    } else {
        s.to_string()
    }
}

/// Go `repoAt`: a (host, repo root) pair for policy lookups.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct RepoAt {
    pub on: String,
    pub root: String,
}

impl Settings {
    /// Go `Settings.sessionCap()`.
    pub fn session_cap(&self) -> i64 {
        session_cap(self.no_session_cap, self.session_cap)
    }

    /// Go `Settings.hostCap(name)`.
    pub fn host_cap(&self, name: &str) -> i64 {
        if name.is_empty() {
            return self.session_cap();
        }
        let Some(c) = self.host(name) else { return DEFAULT_HOST_CAP };
        if c.cap == 0 {
            return DEFAULT_HOST_CAP;
        }
        if c.cap < 0 {
            return 0;
        }
        c.cap
    }
}

impl Agent {
    /// Go `Agent.holdsSlot()`.
    pub fn holds_slot(&self) -> bool {
        let i = self.mu.lock();
        i.claimed || matches!(i.state, State::Starting | State::Working | State::NeedsYou)
    }
}

struct HubPolicyReader<'a>(&'a Hub);

impl PolicyReader for HubPolicyReader<'_> {
    fn read_policy(&self, on: &str, path: &str) -> std::io::Result<Option<Vec<u8>>> {
        let Some(host) = self.0.hosts().host_for(on) else {
            return Err(std::io::Error::other(format!("{on} is offline")));
        };
        let ctx = sb_hosts::Ctx::background().with_timeout(Duration::from_secs(20));
        match host.read_file(&ctx, path, 1 << 20) {
            Ok(b) => Ok(Some(b)),
            Err(sb_hosts::HostError::NotExist(_)) => Ok(None),
            Err(e) => Err(std::io::Error::other(e.to_string())),
        }
    }
}

impl Hub {
    /// Local repo root via `sb-repo`; remote via `git rev-parse` over the host.
    pub fn repo_root(&self, on: &str, dir: &str) -> String {
        if dir.is_empty() {
            return String::new();
        }
        if on.is_empty() {
            return sb_repo::Direct::default().root(dir);
        }
        let Some(host) = self.hosts().host_for(on) else { return String::new() };
        let ctx = sb_hosts::Ctx::background().with_timeout(Duration::from_secs(20));
        let res = host.run(
            &ctx,
            HostCmd {
                argv: vec![
                    "git".into(),
                    "-C".into(),
                    dir.to_string(),
                    "rev-parse".into(),
                    "--path-format=absolute".into(),
                    "--git-common-dir".into(),
                ],
                timeout: Duration::from_secs(20),
                ..Default::default()
            },
        );
        let Ok(r) = res else { return String::new() };
        if r.code != 0 {
            return String::new();
        }
        let common = String::from_utf8_lossy(&r.out).trim().to_string();
        if let Some(parent) = common.strip_suffix("/.git") {
            return parent.to_string();
        }
        let top = host.run(
            &ctx,
            HostCmd {
                argv: vec!["git".into(), "-C".into(), dir.to_string(), "rev-parse".into(), "--show-toplevel".into()],
                timeout: Duration::from_secs(20),
                ..Default::default()
            },
        );
        top.ok()
            .filter(|r| r.code == 0)
            .map(|r| String::from_utf8_lossy(&r.out).trim().to_string())
            .unwrap_or_default()
    }

    /// Reads the repo policy for `(on, root)` using this hub's hosts.
    pub fn read_policy(&self, on: &str, root: &str) -> anyhow::Result<Policy> {
        read_policy(on, root, &HubPolicyReader(self))
    }

    /// Go `Hub.checkPolicyMode(on, dir, mode)`.
    pub fn check_policy_mode(&self, on: &str, dir: &str, mode: &str) -> anyhow::Result<()> {
        let root = self.repo_root(on, dir);
        self.check_policy_mode_at(on, &root, mode)
    }

    /// Go `Hub.checkPolicyModeAt(on, root, mode)`.
    pub fn check_policy_mode_at(&self, on: &str, root: &str, mode: &str) -> anyhow::Result<()> {
        if !on.is_empty() && self.hosts().host_state(on) != HostState::Connected {
            anyhow::bail!("{on} is unreachable, so the repo's {POLICY_FILE} cannot be checked; change the mode when it is back");
        }
        let p = self.read_policy(on, root)?;
        check_policy_mode(&p, root, mode)
    }

    /// Go `Hub.allowedModes(on, dir, root)`.
    pub fn allowed_modes(&self, on: &str, dir: &str, root: &str) -> Vec<String> {
        if !on.is_empty() && self.hosts().host_state(on) != HostState::Connected {
            return Vec::new();
        }
        let root = if root.is_empty() { self.repo_root(on, dir) } else { root.to_string() };
        self.read_policy(on, &root).map(|p| p.allowed_modes).unwrap_or_default()
    }

    /// Go `Hub.policyMode(on, dir, mode)`.
    pub fn policy_mode(&self, on: &str, dir: &str, mode: &str) -> String {
        let mode = if mode.is_empty() { "default" } else { mode };
        let root = self.repo_root(on, dir);
        match self.read_policy(on, &root) {
            Ok(p) => policy_mode_pick(&p.allowed_modes, mode),
            Err(_) => mode.to_string(),
        }
    }

    /// Go `Hub.repoCap(on, root)`.
    pub fn repo_cap(&self, on: &str, root: &str) -> anyhow::Result<i64> {
        Ok(self.read_policy(on, root)?.max_sessions)
    }

    /// Go `Hub.slotFor(on, root)`.
    pub fn slot_for(&self, on: &str, root: &str) -> String {
        let (mut all, mut here) = (0i64, 0i64);
        for a in self.agents() {
            if !a.holds_slot() {
                continue;
            }
            let i = a.mu.lock();
            if i.meta.host == on {
                all += 1;
                if !root.is_empty() && i.meta.repo == root {
                    here += 1;
                }
            }
        }
        let host_cap = self.settings().host_cap(on);
        let repo_cap = self.repo_cap(on, root);
        slot_why(on, root, all, here, host_cap, repo_cap)
    }

    /// Go `Hub.holdForSlot(a, from)`.
    pub fn hold_for_slot(self: &Arc<Self>, a: &Arc<Agent>, from: &str) {
        {
            let mut i = a.mu.lock();
            i.meta.held = true;
            let brief = i.meta.brief.clone();
            i.enqueue_with(&brief, from, Vec::new());
        }
        self.holding.store(true, Ordering::SeqCst);
        self.save();
        a.changed();
    }

    /// Go `Hub.releaseHeld()`.
    pub fn release_held(self: &Arc<Self>) {
        let _g = self.slot_mu.lock();
        let mut left = false;
        for a in self.agents() {
            let (held, on, repo) = {
                let i = a.mu.lock();
                (i.meta.held, i.meta.host.clone(), i.meta.repo.clone())
            };
            if !held {
                continue;
            }
            if !self.slot_for(&on, &repo).is_empty() {
                left = true;
                continue;
            }
            {
                let mut i = a.mu.lock();
                i.meta.held = false;
                i.claimed = true;
            }
            let a2 = a.clone();
            std::thread::spawn(move || a2.send_from("", "dispatcher"));
        }
        self.holding.store(left, Ordering::SeqCst);
        let h = self.clone();
        std::thread::spawn(move || h.save());
    }

    /// Go `Hub.goalAgents(goal)`.
    pub fn goal_agents(&self, goal: &str) -> Vec<Arc<Agent>> {
        if goal.is_empty() {
            return Vec::new();
        }
        self.agents()
            .into_iter()
            .filter(|a| a.mu.lock().meta.goal == goal)
            .collect()
    }

    /// Go `Hub.goalSpend(goal)`.
    pub fn goal_spend(&self, goal: &str) -> (Spend, Vec<String>) {
        let mut s = Spend::default();
        let mut unknown = Vec::new();
        for a in self.goal_agents(goal) {
            let (snap, title) = {
                let i = a.mu.lock();
                (
                    Snapshot { cost: i.cost, cost_unknown: i.cost_unknown, ..Default::default() },
                    i.meta.title.clone(),
                )
            };
            s.add(&snap);
            if snap.cost_unknown {
                unknown.push(title);
            }
        }
        (s, unknown)
    }

    /// Go `Hub.goalCap(goal, repos...)`.
    pub fn goal_cap(&self, goal: &str, repos: &[RepoAt]) -> f64 {
        self.goal_cap_read(goal, repos).0
    }

    /// Go `Hub.goalCapRead(goal, repos...)`.
    pub fn goal_cap_read(&self, goal: &str, repos: &[RepoAt]) -> (f64, Option<anyhow::Error>) {
        let mut limit = self.settings().goal_cap_usd;
        let mut list = repos.to_vec();
        for a in self.goal_agents(goal) {
            let i = a.mu.lock();
            list.push(RepoAt { on: i.meta.host.clone(), root: i.meta.repo.clone() });
        }
        list.sort();
        list.dedup();
        let mut unread: Option<anyhow::Error> = None;
        for r in list {
            if !r.on.is_empty() && self.hosts().host_for(&r.on).is_none() {
                // Go skips `missingHost` (a deleted host) here.
                continue;
            }
            match self.read_policy(&r.on, &r.root) {
                Ok(p) => limit = tighter(limit, p.goal_cap_usd),
                Err(e) => {
                    if unread.is_none() {
                        unread = Some(e);
                    }
                }
            }
        }
        (limit, unread)
    }

    /// Go `Hub.goalCapped(goal, repos...)`.
    pub fn goal_capped(&self, goal: &str, repos: &[RepoAt]) -> (bool, String) {
        if goal.is_empty() {
            return (false, String::new());
        }
        let (limit, unread) = self.goal_cap_read(goal, repos);
        if let Some(e) = unread {
            return (true, format!("a repo cap for {goal} cannot be read now: {e}"));
        }
        if limit <= 0.0 {
            return (false, String::new());
        }
        let (s, unknown) = self.goal_spend(goal);
        if s.known < limit {
            return (false, String::new());
        }
        let mut why = format!("{goal} has spent ${:.2} of its ${:.2} cap", s.known, limit);
        let u = uncounted(&unknown);
        if !u.is_empty() {
            why += "; ";
            why += &u;
        }
        (true, why)
    }

    /// Go `Hub.goalCapNote(goal)`.
    pub fn goal_cap_note(&self, goal: &str) -> String {
        let limit = self.goal_cap(goal, &[]);
        let (s, unknown) = self.goal_spend(goal);
        let mut parts = Vec::new();
        if limit > 0.0 {
            parts.push(format!("${:.2} spent, cap ${:.2}", s.known, limit));
        }
        let u = uncounted(&unknown);
        if !u.is_empty() {
            parts.push(u);
        }
        parts.join("; ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoRemote;
    impl PolicyReader for NoRemote {
        fn read_policy(&self, _: &str, _: &str) -> std::io::Result<Option<Vec<u8>>> {
            Err(std::io::Error::other("offline"))
        }
    }

    #[test]
    fn the_default_session_cap_is_six_and_no_cap_turns_it_off() {
        assert_eq!(session_cap(false, 0), 6);
        assert_eq!(session_cap(false, 3), 3);
        assert_eq!(session_cap(true, 3), 0);
    }

    // The policy half of TestARepoPolicyOnlyTightensYourCapsAndModes; goal caps over live
    // sessions are checked once the hub is ported.
    #[test]
    fn a_repo_policy_only_tightens_your_caps_and_modes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        let write = |body: &str| std::fs::write(dir.path().join(POLICY_FILE), body).unwrap();
        write(r#"{"allowedModes": ["default", "plan"], "maxSessions": 10, "goalCapUSD": 5}"#);
        let p = read_policy("", &root, &NoRemote).unwrap();
        assert_eq!(tighter(20.0, p.goal_cap_usd), 5.0);
        assert_eq!(p.max_sessions, 10);
        let err = check_policy_mode(&p, &root, "acceptEdits").unwrap_err().to_string();
        assert!(err.contains(".switchboard.json"), "{err}");
        assert!(check_policy_mode(&p, &root, "plan").is_ok());
        assert_eq!(policy_mode_pick(&p.allowed_modes, "auto"), "default");

        write(r#"{"goalCapUSD": 50}"#);
        let p = read_policy("", &root, &NoRemote).unwrap();
        assert_eq!(tighter(20.0, p.goal_cap_usd), 20.0, "a $50 policy loosened your $20 cap");
        assert_eq!(tighter(0.0, p.goal_cap_usd), 50.0);

        write(r#"{"allowedModes": ["bypassPermissions"]"#);
        let err = read_policy("", &root, &NoRemote).unwrap_err().to_string();
        assert!(err.contains(".switchboard.json"), "{err}");
        assert_eq!(read_policy("", "", &NoRemote).unwrap(), Policy::default());
    }

    #[test]
    fn a_repo_cap_that_cannot_be_read_holds_the_dispatcher() {
        let why = slot_why("far", "/srv/r-x", 0, 0, 6, Err(anyhow::anyhow!("offline")));
        assert!(why.contains("cannot be read"), "{why}");
        assert_eq!(slot_why("far", "/srv/r-x", 0, 0, 6, Ok(1)), "");
        assert!(slot_why("", "/srv/r", 2, 0, 2, Ok(0)).contains("2 of 2"));
        assert!(slot_why("", "/srv/r", 1, 1, 6, Ok(1)).contains(".switchboard.json"));
    }

    #[test]
    fn uncounted_names_the_sessions() {
        assert_eq!(uncounted(&[]), "");
        assert_eq!(uncounted(&["Eddie".into()]), "1 session (Eddie) reports no cost and is not counted");
        let four: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        assert_eq!(uncounted(&four), "4 sessions (a, b, c and 1 more) report no cost and are not counted");
    }

    #[test]
    fn policy_json_round_trips_with_go_tags() {
        let p: Policy = serde_json::from_str(r#"{"allowedModes":["plan"],"worktree":{"use":"x","copy":null}}"#).unwrap();
        assert_eq!(p.worktree.r#use, "x");
        assert_eq!(serde_json::to_string(&p).unwrap(), r#"{"allowedModes":["plan"],"worktree":{"use":"x"}}"#);
        assert_eq!(serde_json::to_string(&Policy::default()).unwrap(), "{}");
    }

    fn init_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        let run = |args: &[&str]| {
            let st = std::process::Command::new("git")
                .arg("-C")
                .arg(p)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "t@e.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "t@e.com")
                .output()
                .unwrap();
            assert!(st.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&st.stderr));
        };
        run(&["init", "-q"]);
        std::fs::write(p.join("a.txt"), "one\n").unwrap();
        run(&["add", "a.txt"]);
        run(&["commit", "-q", "-m", "init"]);
        dir
    }

    struct PolicyHostApi {
        name: String,
        away: Arc<std::sync::atomic::AtomicBool>,
    }

    impl crate::traits::HostApi for PolicyHostApi {
        fn name(&self) -> &str {
            &self.name
        }
        fn is_local(&self) -> bool {
            false
        }
        fn state(&self) -> HostState {
            if self.away.load(Ordering::SeqCst) {
                HostState::Unreachable
            } else {
                HostState::Connected
            }
        }
        fn info(&self, _ctx: &sb_hosts::Ctx) -> sb_hosts::HostResult<sb_hosts::Info> {
            Err(sb_hosts::HostError::Offline)
        }
        fn run(&self, _ctx: &sb_hosts::Ctx, _c: HostCmd) -> sb_hosts::HostResult<crate::traits::HostResult> {
            Err(sb_hosts::HostError::Offline)
        }
        fn start(
            &self,
            _s: crate::traits::HostSpec,
            _on_line: Box<dyn Fn(&[u8]) + Send + Sync>,
        ) -> sb_hosts::HostResult<Arc<dyn crate::traits::HostProc>> {
            Err(sb_hosts::HostError::Offline)
        }
        fn read_file(&self, _ctx: &sb_hosts::Ctx, path: &str, _max: i64) -> sb_hosts::HostResult<Vec<u8>> {
            if self.away.load(Ordering::SeqCst) {
                return Err(sb_hosts::HostError::Offline);
            }
            if path.ends_with(POLICY_FILE) {
                return Ok(br#"{"maxSessions": 1}"#.to_vec());
            }
            Err(sb_hosts::HostError::NotExist(path.into()))
        }
        fn write_file(&self, _ctx: &sb_hosts::Ctx, _path: &str, _data: &[u8], _mode: u32) -> sb_hosts::HostResult<()> {
            Err(sb_hosts::HostError::Offline)
        }
        fn stat(&self, _ctx: &sb_hosts::Ctx, _path: &str) -> sb_hosts::HostResult<sb_hosts::FileInfo> {
            Err(sb_hosts::HostError::Offline)
        }
        fn remove(&self, _ctx: &sb_hosts::Ctx, _path: &str) -> sb_hosts::HostResult<()> {
            Err(sb_hosts::HostError::Offline)
        }
        fn remove_all(&self, _ctx: &sb_hosts::Ctx, _path: &str) -> sb_hosts::HostResult<()> {
            Err(sb_hosts::HostError::Offline)
        }
        fn mkdir_all(&self, _ctx: &sb_hosts::Ctx, _path: &str, _mode: u32) -> sb_hosts::HostResult<()> {
            Err(sb_hosts::HostError::Offline)
        }
        fn real_path(&self, _ctx: &sb_hosts::Ctx, _path: &str) -> sb_hosts::HostResult<String> {
            Err(sb_hosts::HostError::Offline)
        }
        fn copy_file(&self, _ctx: &sb_hosts::Ctx, _src: &str, _dst: &str) -> sb_hosts::HostResult<()> {
            Err(sb_hosts::HostError::Offline)
        }
        fn temp_file(&self, _ctx: &sb_hosts::Ctx, _prefix: &str) -> sb_hosts::HostResult<String> {
            Err(sb_hosts::HostError::Offline)
        }
        fn read_at(&self, _ctx: &sb_hosts::Ctx, _path: &str, _off: i64, _n: usize) -> sb_hosts::HostResult<Vec<u8>> {
            Err(sb_hosts::HostError::Offline)
        }
        fn append(&self, _ctx: &sb_hosts::Ctx, _path: &str, _data: &[u8]) -> sb_hosts::HostResult<()> {
            Err(sb_hosts::HostError::Offline)
        }
        fn load(&self, _ctx: &sb_hosts::Ctx) -> sb_hosts::HostResult<sb_hosts::Load> {
            Err(sb_hosts::HostError::Offline)
        }
        fn usage(&self, _ctx: &sb_hosts::Ctx, _pids: &[i32]) -> sb_hosts::HostResult<HashMap<i32, sb_hosts::Usage>> {
            Err(sb_hosts::HostError::Offline)
        }
        fn relay(&self, _ctx: &sb_hosts::Ctx, _port: u16) -> sb_hosts::HostResult<u16> {
            Err(sb_hosts::HostError::Offline)
        }
    }

    struct TestHostsHub {
        hosts: Mutex<HashMap<String, Arc<PolicyHostApi>>>,
    }

    impl crate::traits::HostsHub for TestHostsHub {
        fn host_for(&self, name: &str) -> Option<Arc<dyn crate::traits::HostApi>> {
            self.hosts.lock().get(name).map(|h| h.clone() as Arc<dyn crate::traits::HostApi>)
        }
        fn host_state(&self, name: &str) -> HostState {
            if name.is_empty() {
                return HostState::Connected;
            }
            self.hosts.lock().get(name).map_or(HostState::Unreachable, |h| crate::traits::HostApi::state(h.as_ref()))
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    // Full Hub port of caps_test.go TestARepoPolicyOnlyTightensYourCapsAndModes.
    #[test]
    fn hub_repo_policy_only_tightens_your_caps_and_modes() {
        let dir = init_repo();
        let repo = dir.path().to_string_lossy().into_owned();
        let h = Hub::new(Default::default(), "");
        {
            let mut i = h.mu.lock();
            i.settings.session_cap = 2;
            i.settings.goal_cap_usd = 20.0;
        }
        let root = h.repo_root("", &repo);
        let a = Agent::new(
            Arc::downgrade(&h),
            crate::types::Meta { id: "s".into(), title: "Slartibartfast".into(), cwd: repo.clone(), repo: root.clone(), goal: "Build Earth".into(), ..Default::default() },
        );
        h.mu.lock().agents.push(a);

        let write = |body: &str| std::fs::write(dir.path().join(POLICY_FILE), body).unwrap();
        write(r#"{"allowedModes": ["default", "plan"], "maxSessions": 10, "goalCapUSD": 5}"#);
        assert_eq!(h.goal_cap("Build Earth", &[]), 5.0);
        assert_eq!(h.repo_cap("", &root).unwrap(), 10);
        assert!(h.check_policy_mode("", &repo, "acceptEdits").unwrap_err().to_string().contains(POLICY_FILE));
        assert!(h.check_policy_mode("", &repo, "plan").is_ok());
        assert_eq!(h.policy_mode("", &repo, "auto"), "default");

        write(r#"{"goalCapUSD": 50}"#);
        assert_eq!(h.goal_cap("Build Earth", &[]), 20.0);
        h.mu.lock().settings.goal_cap_usd = 0.0;
        assert_eq!(h.goal_cap("Build Earth", &[]), 50.0);

        write(r#"{"allowedModes": ["bypassPermissions"]"#);
        assert!(h.check_policy_mode("", &repo, "default").unwrap_err().to_string().contains(POLICY_FILE));
    }

    // Port of caps_test.go TestAGoalAtItsDollarCapRefusesTheDispatcherButNotYou (goal cap logic).
    #[test]
    fn a_goal_at_its_dollar_cap_reports_spend_and_uncounted_sessions() {
        let h = Hub::new(Default::default(), "");
        h.mu.lock().settings.goal_cap_usd = 5.0;
        let trillian = Agent::new(
            Arc::downgrade(&h),
            crate::types::Meta { id: "t".into(), title: "Trillian".into(), goal: "Find the Question".into(), cost: Some(5.25), ..Default::default() },
        );
        let eddie = Agent::new(
            Arc::downgrade(&h),
            crate::types::Meta { id: "e".into(), provider: "codex".into(), title: "Eddie".into(), goal: "Find the Question".into(), launched: true, ..Default::default() },
        );
        h.mu.lock().agents = vec![trillian, eddie];
        let (capped, why) = h.goal_capped("Find the Question", &[]);
        assert!(capped && why.contains("$5.00") && why.contains("Eddie") && why.contains("1 session"), "goal_capped: {capped} {why:?}");
        let note = h.goal_cap_note("Find the Question");
        assert!(note.contains("$5.25 spent, cap $5.00") && note.contains("Eddie"), "note: {note:?}");
    }

    // Port of caps_test.go TestAModeChangeOnAHostThatIsAwayIsNotLetThroughUnchecked.
    #[test]
    fn a_mode_change_on_a_host_that_is_away_is_not_let_through_unchecked() {
        let h = Hub::new(Default::default(), "");
        let hh = Arc::new(TestHostsHub { hosts: Mutex::new(HashMap::new()) });
        h.install_hosts(hh);
        let err = h.check_policy_mode_at("gone-policy", "/srv/app", "bypassPermissions").unwrap_err().to_string();
        assert!(err.contains("unreachable"), "{err}");
    }

    // Port of caps_test.go TestARepoCapThatCannotBeReadHoldsTheDispatcher & TestAGoalCapThatCannotBeReadRefusesTheDispatcher.
    #[test]
    fn remote_repo_and_goal_caps_hold_while_away_and_clear_when_back() {
        let away = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let api = Arc::new(PolicyHostApi { name: "far".into(), away: away.clone() });
        let hh = Arc::new(TestHostsHub { hosts: Mutex::new(HashMap::from([("far".into(), api)])) });
        let h = Hub::new(Default::default(), "");
        h.install_hosts(hh);
        let root = format!("/srv/r-{}", &crate::agent::new_id()[..8]);
        assert!(!h.slot_for("far", &root).is_empty(), "a repo whose policy cannot be read gave a slot");
        let (capped, why) = h.goal_capped("Build Earth", &[RepoAt { on: "far".into(), root: root.clone() }]);
        assert!(capped && why.contains("cannot be read"), "capped {capped} {why:?}");

        away.store(false, Ordering::SeqCst);
        assert_eq!(h.slot_for("far", &root), "", "no session runs, yet slot refused");
        let (capped, why) = h.goal_capped("Build Earth", &[RepoAt { on: "far".into(), root }]);
        assert!(!capped, "capped with nothing spent: {why}");
    }

    // Port of caps_test.go TestAGoalWithASessionOnADeletedHostIsNotRefused.
    #[test]
    fn a_goal_with_a_session_on_a_deleted_host_is_not_refused() {
        let h = Hub::new(Default::default(), "");
        let hh = Arc::new(TestHostsHub { hosts: Mutex::new(HashMap::new()) });
        h.install_hosts(hh);
        let (capped, why) = h.goal_capped("Build Earth", &[RepoAt { on: format!("deleted-{}", &crate::agent::new_id()[..6]), root: "/srv/r".into() }]);
        assert!(!capped, "refused for a host that does not exist: {why}");
    }
}
