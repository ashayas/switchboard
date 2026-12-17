//! Operators: standing identities with their own memory across sessions. Port of operator.go.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::{DateTime, Local, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent::new_id;
use crate::hub::Hub;
use crate::time::GoTime;
use crate::types::{Meta, Operator, Settings, CLOUD_HOST};

/// How much an operator may do on its own.
pub const AGENCY_ADVISOR: &str = "advisor";
pub const AGENCY_WORKER: &str = "worker";
pub const AGENCY_AUTONOMOUS: &str = "autonomous";

pub const AGENCY_LEVELS: [&str; 3] = [AGENCY_ADVISOR, AGENCY_WORKER, AGENCY_AUTONOMOUS];

/// The permission mode an agency starts a session in.
pub fn agency_mode(agency: &str) -> &'static str {
    match agency {
        AGENCY_ADVISOR => "plan",
        AGENCY_WORKER => "default",
        AGENCY_AUTONOMOUS => "acceptEdits",
        _ => "",
    }
}

/// The paragraph each agency adds to the operator's prompt.
pub fn agency_prompt(agency: &str) -> &'static str {
    match agency {
        AGENCY_ADVISOR => "Your agency is advisor: investigate and propose. Do not edit files or run commands that change anything until the user agrees to your plan.",
        AGENCY_WORKER => "Your agency is worker: do the work you were given. Ask the user before anything outside its scope, anything hard to undo, or anything that reaches beyond this machine.",
        AGENCY_AUTONOMOUS => "Your agency is autonomous: carry the task through on your own judgment. Ask the user only when you are blocked, or before a step that is hard to undo or reaches beyond this machine.",
        _ => "",
    }
}

/// The MCP tool an operator session keeps its memory with.
pub const MEMORY_TOOL: &str = "memory";

/// An operator's agency, defaulting to worker. Port of Operator.agency on the raw field.
pub fn agency_or_worker(agency: &str) -> &str {
    if agency.is_empty() {
        AGENCY_WORKER
    } else {
        agency
    }
}

/// The mode an operator's sessions start in; "" for no operator (empty id).
pub fn operator_mode(id: &str, agency: &str) -> &'static str {
    if id.is_empty() {
        return "";
    }
    agency_mode(agency_or_worker(agency))
}

/// Checks an operator's name and agency against the others (`others` gives each one's
/// (id, name)). Port of checkOperator on the fields it reads.
pub fn check_operator_fields<'a>(
    others: impl IntoIterator<Item = (&'a str, &'a str)>,
    id: &str,
    name: &str,
    agency: &str,
) -> anyhow::Result<()> {
    let name = name.trim();
    if name.is_empty() {
        anyhow::bail!("an operator needs a name");
    }
    if name.eq_ignore_ascii_case("dispatcher") {
        anyhow::bail!("dispatcher is reserved; pick another name");
    }
    if !agency.is_empty() && !AGENCY_LEVELS.contains(&agency) {
        anyhow::bail!("unknown agency {}; use {}", crate::effort::go_quote(agency), AGENCY_LEVELS.join(", "));
    }
    for (oid, oname) in others {
        if oid != id && oname.trim().to_lowercase() == name.to_lowercase() {
            anyhow::bail!("an operator named {oname} already exists");
        }
    }
    Ok(())
}

/// The session prompt with the operator block after it.
pub fn with_operator(base: &str, block: &str) -> String {
    match (base.is_empty(), block.is_empty()) {
        (_, true) => base.to_string(),
        (true, false) => block.to_string(),
        _ => format!("{base}\n\n{block}"),
    }
}

impl Operator {
    /// Go `Operator.agency()`.
    pub fn effective_agency(&self) -> &str {
        agency_or_worker(&self.agency)
    }

    /// Go `Operator.mode()`.
    pub fn mode(&self) -> &'static str {
        operator_mode(&self.id, &self.agency)
    }
}

/// Go `checkOperator(all, o)`.
pub fn check_operator(all: &[Operator], o: &Operator) -> anyhow::Result<()> {
    check_operator_fields(
        all.iter().map(|x| (x.id.as_str(), x.name.as_str())),
        &o.id,
        &o.name,
        &o.agency,
    )
}

impl Settings {
    /// Go `Settings.operator(id)`.
    pub fn operator(&self, id: &str) -> Option<&Operator> {
        self.operators.iter().find(|o| o.id == id)
    }

    /// Go `Settings.operatorNamed(ref)`.
    pub fn operator_named(&self, r: &str) -> Option<&Operator> {
        let r = r.trim();
        let r = r.strip_prefix('@').unwrap_or(r);
        self.operators.iter().find(|o| o.id == r || o.name.eq_ignore_ascii_case(r))
    }
}

// ---------------------------------------------------------------- on-disk operator store (sb-opmem compatible)

pub const OPMEM_PROMPT_BUDGET: usize = 16 << 10;
pub const OPMEM_CAP: usize = 64 << 10;
pub const OPMEM_GENERAL: &str = "general";
pub const OPMEM_REPO: &str = "repo";

static OPMEM_MU: Mutex<()> = Mutex::new(());

fn test_operators_home() -> &'static Mutex<Option<PathBuf>> {
    static H: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(None))
}

/// Overrides the operators data directory (used by tests to avoid mutating process-wide `$HOME`).
pub fn set_operators_home_override(dir: Option<PathBuf>) -> Option<PathBuf> {
    std::mem::replace(&mut *test_operators_home().lock(), dir)
}

fn data_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    if let Some(h) = home {
        return h.join("Library/Application Support");
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(p) = std::env::var_os("XDG_DATA_HOME") {
            let p = PathBuf::from(p);
            if p.is_absolute() {
                return p;
            }
        }
        if let Some(h) = home {
            return h.join(".local/share");
        }
    }
    #[cfg(target_os = "windows")]
    if let Some(p) = std::env::var_os("APPDATA") {
        return PathBuf::from(p);
    }
    std::env::temp_dir()
}

/// Go `operatorsHome()`.
pub fn operators_home() -> PathBuf {
    if let Some(p) = test_operators_home().lock().clone() {
        return p;
    }
    data_dir().join("switchboard").join("operators")
}

#[derive(Clone, Debug, Default)]
pub struct OpMemEntry {
    pub id: String,
    pub scope: String,
    pub repo: String,
    pub created: DateTime<Utc>,
    pub updated: DateTime<Utc>,
    pub session: String,
    pub recalls: i32,
    pub body: String,
}

impl OpMemEntry {
    pub fn size(&self) -> usize {
        self.body.len()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OpMemRun {
    pub date: GoTime,
    pub session: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub repo: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub goal: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub host: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
}

impl OpMemRun {
    pub fn line(&self) -> String {
        let mut s = format!("{} {}", self.date.0.with_timezone(&Local).format("%Y-%m-%d"), self.title);
        if !self.repo.is_empty() {
            s += &format!(" in {}", self.repo);
        }
        if !self.goal.is_empty() {
            s += &format!(", goal {}", self.goal);
        }
        if !self.host.is_empty() {
            s += &format!(", on {}", self.host);
        }
        s += &format!(
            ": {}",
            if self.outcome.is_empty() {
                "no outcome recorded"
            } else {
                &self.outcome
            }
        );
        if let Some(c) = self.cost {
            s += &format!(", ${c:.2}");
        }
        s
    }
}

#[derive(Clone, Debug)]
pub struct OpMemStore {
    pub dir: PathBuf,
}

pub fn operator_store(id: &str) -> OpMemStore {
    OpMemStore { dir: operators_home().join(id) }
}

fn entry_where(e: &OpMemEntry) -> &str {
    if e.scope == OPMEM_REPO {
        &e.repo
    } else {
        OPMEM_GENERAL
    }
}

fn private_dir(p: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(p)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn write_private(p: &Path, b: &[u8]) -> anyhow::Result<()> {
    if let Some(parent) = p.parent() {
        private_dir(parent)?;
    }
    let mut t = p.as_os_str().to_owned();
    t.push(".tmp");
    let t = PathBuf::from(t);
    let mut f = fs::File::create(&t)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
    }
    f.write_all(b)?;
    drop(f);
    fs::rename(t, p)?;
    Ok(())
}

fn format_opmem_entry(e: &OpMemEntry) -> String {
    let mut s = format!("---\nscope: {}\n", e.scope);
    if !e.repo.is_empty() {
        s += &format!("repo: {}\n", e.repo);
    }
    s += &format!(
        "created: {}\nupdated: {}\n",
        e.created.format("%Y-%m-%dT%H:%M:%SZ"),
        e.updated.format("%Y-%m-%dT%H:%M:%SZ")
    );
    if !e.session.is_empty() {
        s += &format!("session: {}\n", e.session);
    }
    s += &format!("recalls: {}\n---\n{}\n", e.recalls, e.body);
    s
}

fn parse_opmem_entry(s: &str) -> OpMemEntry {
    let mut e = OpMemEntry::default();
    if let Some(rest) = s.strip_prefix("---\n") {
        let (head, body) = rest.split_once("\n---\n").unwrap_or((rest, ""));
        for l in head.lines() {
            if let Some((k, v)) = l.split_once(':') {
                let v = v.trim();
                match k.trim() {
                    "scope" => e.scope = v.into(),
                    "repo" => e.repo = v.into(),
                    "session" => e.session = v.into(),
                    "recalls" => e.recalls = v.parse().unwrap_or(0),
                    "created" => e.created = v.parse().unwrap_or_default(),
                    "updated" => e.updated = v.parse().unwrap_or_default(),
                    _ => {}
                }
            }
        }
        e.body = body.trim().into();
    } else {
        e.body = s.trim().into();
    }
    if e.scope != OPMEM_REPO {
        e.scope = OPMEM_GENERAL.into();
        e.repo.clear();
    }
    e
}

impl OpMemStore {
    fn entry_path(&self, id: &str) -> anyhow::Result<PathBuf> {
        anyhow::ensure!(
            !id.is_empty() && id.len() <= 64 && id.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'),
            "no memory entry {id:?}"
        );
        Ok(self.dir.join("memory").join(format!("{id}.md")))
    }

    pub fn get(&self, id: &str) -> anyhow::Result<OpMemEntry> {
        let path = self.entry_path(id)?;
        let content = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => anyhow::bail!("no memory entry {id:?}"),
            Err(e) => return Err(e.into()),
        };
        let mut e = parse_opmem_entry(&content);
        e.id = id.into();
        Ok(e)
    }

    pub fn entries(&self) -> anyhow::Result<Vec<OpMemEntry>> {
        let names = match fs::read_dir(self.dir.join("memory")) {
            Ok(x) => x,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e.into()),
        };
        let mut out = vec![];
        for n in names.flatten() {
            if let Some(id) = n.file_name().to_str().and_then(|s| s.strip_suffix(".md")) {
                if let Ok(e) = self.get(id) {
                    out.push(e);
                }
            }
        }
        out.sort_by_key(|e| e.created);
        Ok(out)
    }

    pub fn put(&self, mut e: OpMemEntry) -> anyhow::Result<OpMemEntry> {
        let _g = OPMEM_MU.lock();
        e.body = e.body.trim().into();
        anyhow::ensure!(!e.body.is_empty(), "a memory entry needs text");
        if (e.scope.is_empty() && e.repo.is_empty()) || e.scope == OPMEM_GENERAL {
            e.scope = OPMEM_GENERAL.into();
            e.repo.clear();
        } else if e.scope.is_empty() || e.scope == OPMEM_REPO {
            anyhow::ensure!(!e.repo.is_empty(), "a repo entry needs a repo");
            e.scope = OPMEM_REPO.into();
        } else {
            anyhow::bail!("unknown scope {:?}; use general or repo", e.scope);
        }
        let now = Utc::now();
        if e.id.is_empty() {
            let mut b = [0u8; 6];
            getrandom::getrandom(&mut b).expect("random");
            e.id = hex::encode(b);
            e.created = now;
        } else {
            e.created = self.get(&e.id)?.created;
        }
        e.updated = now;
        write_private(&self.entry_path(&e.id)?, format_opmem_entry(&e).as_bytes())?;
        Ok(e)
    }

    pub fn recalled(&self, ids: &[String]) -> anyhow::Result<()> {
        let _g = OPMEM_MU.lock();
        for id in ids {
            if let Ok(mut e) = self.get(id) {
                e.recalls += 1;
                write_private(&self.entry_path(id)?, format_opmem_entry(&e).as_bytes())?;
            }
        }
        Ok(())
    }

    pub fn size(&self) -> anyhow::Result<usize> {
        Ok(self.entries()?.iter().map(OpMemEntry::size).sum())
    }

    pub fn remove_all(&self) -> anyhow::Result<()> {
        let _g = OPMEM_MU.lock();
        if self.dir.exists() {
            fs::remove_dir_all(&self.dir)?;
        }
        Ok(())
    }

    pub fn add_run(&self, mut r: OpMemRun) -> anyhow::Result<()> {
        let _g = OPMEM_MU.lock();
        if r.date.is_zero() {
            r.date = GoTime::now();
        }
        private_dir(&self.dir)?;
        let mut o = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.dir.join("runs.jsonl"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = o.set_permissions(fs::Permissions::from_mode(0o600));
        }
        writeln!(o, "{}", serde_json::to_string(&r)?)?;
        Ok(())
    }

    pub fn runs(&self) -> anyhow::Result<Vec<OpMemRun>> {
        let b = match fs::read_to_string(self.dir.join("runs.jsonl")) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e.into()),
        };
        Ok(b.lines().filter_map(|s| serde_json::from_str(s).ok()).collect())
    }

    pub fn update_run(&self, session: &str, f: impl FnOnce(&mut OpMemRun)) -> anyhow::Result<()> {
        let _g = OPMEM_MU.lock();
        let mut runs = self.runs()?;
        let Some(r) = runs.iter_mut().rev().find(|r| r.session == session) else {
            anyhow::bail!("no run for session {session}");
        };
        f(r);
        let mut b = String::new();
        for r in runs {
            b += &serde_json::to_string(&r)?;
            b.push('\n');
        }
        write_private(&self.dir.join("runs.jsonl"), b.as_bytes())
    }
}

pub fn opmem_for_prompt(entries: &[OpMemEntry], repo: &str, budget: usize) -> Vec<OpMemEntry> {
    let mut picked: Vec<_> = entries
        .iter()
        .filter(|e| e.scope == OPMEM_GENERAL || (!repo.is_empty() && e.repo == repo))
        .cloned()
        .collect();
    picked.sort_by(|a, b| (b.scope == OPMEM_REPO).cmp(&(a.scope == OPMEM_REPO)).then(b.updated.cmp(&a.updated)));
    let mut used = 0;
    picked.retain(|e| {
        if used + e.size() > budget {
            false
        } else {
            used += e.size();
            true
        }
    });
    picked
}

pub fn opmem_remote_key(raw: &str) -> String {
    let s = raw.trim();
    let s = if let Some(rest) = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")).or_else(|| s.strip_prefix("ssh://")) {
        let rest = rest.split_once('@').map(|(_, r)| r).unwrap_or(rest);
        if let Some((host, path)) = rest.split_once('/') {
            let host = host.split(':').next().unwrap_or(host);
            format!("{}/{}", host.to_lowercase(), path.trim_matches('/'))
        } else {
            s.into()
        }
    } else if let Some((_, rest)) = s.split_once('@') {
        if let Some((h, p)) = rest.split_once(':') {
            format!("{}/{}", h.to_lowercase(), p.trim_matches('/'))
        } else {
            s.into()
        }
    } else {
        s.into()
    };
    s.strip_suffix(".git").unwrap_or(&s).into()
}

pub fn opmem_repo_key(origin: &str, host: &str, path: &str) -> String {
    let k = opmem_remote_key(origin);
    if !k.is_empty() {
        k
    } else if path.is_empty() {
        String::new()
    } else {
        format!("{}:{path}", if host.is_empty() { "local" } else { host })
    }
}

/// Go `repoKeyOf(m Meta)`.
pub fn repo_key_of(h: Option<&Hub>, m: &Meta) -> String {
    let root = if !m.repo.is_empty() {
        m.repo.clone()
    } else if let Some(hub) = h {
        hub.repo_root(&m.host, &m.cwd)
    } else if m.host.is_empty() {
        sb_repo::Direct::default().root(&m.cwd)
    } else {
        String::new()
    };
    if root.is_empty() {
        return String::new();
    }
    let origin = if m.host.is_empty() {
        match sb_repo::Direct::default().git(&root, &["config", "--get", "remote.origin.url"]) {
            Ok(o) => o,
            Err(e) if e.to_string().ends_with("exit status 1") => String::new(),
            Err(_) => return String::new(),
        }
    } else {
        let Some(host) = h.and_then(|hub| hub.hosts().host_for(&m.host)) else { return String::new() };
        let ctx = sb_hosts::Ctx::background().with_timeout(std::time::Duration::from_secs(20));
        match host.run(
            &ctx,
            crate::traits::HostCmd {
                argv: vec!["git".into(), "-C".into(), root.clone(), "config".into(), "--get".into(), "remote.origin.url".into()],
                timeout: std::time::Duration::from_secs(20),
                ..Default::default()
            },
        ) {
            Ok(r) if r.code == 0 => String::from_utf8_lossy(&r.out).trim().to_string(),
            Ok(r) if r.code == 1 => String::new(),
            _ => return String::new(),
        }
    };
    opmem_repo_key(&origin, &m.host, &root)
}

/// Go `operatorRun`.
#[derive(Clone, Debug)]
pub struct OperatorRun {
    pub op: Operator,
    pub store: OpMemStore,
    pub meta: Meta,
}

impl OperatorRun {
    pub fn repo(&self) -> String {
        repo_key_of(None, &self.meta)
    }

    pub fn log_start(&self) {
        let m = &self.meta;
        let where_ = if m.cloud.is_some() { CLOUD_HOST } else { &m.host };
        let _ = self.store.add_run(OpMemRun {
            session: m.id.clone(),
            title: m.title.clone(),
            repo: self.repo(),
            goal: m.goal.clone(),
            host: where_.to_string(),
            ..Default::default()
        });
    }

    pub fn finish(&self, outcome: &str, cost: Option<f64>, keep: bool) -> anyhow::Result<()> {
        self.store.update_run(&self.meta.id, |run| {
            if !keep || run.outcome.is_empty() {
                run.outcome = outcome.to_string();
            }
            run.cost = cost;
        })
    }

    pub fn block(&self, tools: bool) -> String {
        let o = &self.op;
        let mut b = format!(
            "You are working as {}, an operator the user set up in Switchboard: a standing identity with its own memory across sessions. Other sessions may run as {} at the same time and share that memory.",
            o.name, o.name
        );
        for (label, val) in [
            ("Specialty", &o.specialty),
            ("Personality", &o.personality),
            ("Biases", &o.biases),
        ] {
            let v = val.trim();
            if !v.is_empty() {
                b += &format!("\n{label}: {v}");
            }
        }
        b.push('\n');
        b += agency_prompt(o.effective_agency());

        let all = self.store.entries().unwrap_or_default();
        let chosen = opmem_for_prompt(&all, &self.repo(), OPMEM_PROMPT_BUDGET);
        if !chosen.is_empty() {
            b += "\n\nYour memory for this run, by entry id:";
            let mut ids = Vec::with_capacity(chosen.len());
            for e in &chosen {
                b += &format!("\n- [{}, {}] {}", e.id, entry_where(e), e.body.replace('\n', "\n  "));
                ids.push(e.id.clone());
            }
            let _ = self.store.recalled(&ids);
        }
        let left = all.len().saturating_sub(chosen.len());
        if left > 0 && tools {
            b += &format!("\n{left} more entries are not shown; search them with the {MEMORY_TOOL} tool.");
        }
        let mut runs: Vec<OpMemRun> = self
            .store
            .runs()
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.session != self.meta.id)
            .collect();
        if runs.len() > 5 {
            runs = runs[runs.len() - 5..].to_vec();
        }
        if !runs.is_empty() {
            b += "\n\nYour last runs:";
            for run in &runs {
                b += "\n- ";
                b += &run.line();
            }
        }
        if !tools {
            b += "\n\nThis run cannot write to your memory.";
            return b;
        }
        b += &format!(
            "\n\nUse the {MEMORY_TOOL} tool to keep what will help your later runs. Write a short entry when you learn something lasting about the user, a repo or your specialty, and tag it with the repo when it only applies there. Replace an entry that is out of date and delete one that is wrong. Search memory before guessing at something you may have learned before. Do not store what the repo or this conversation already records."
        );
        b
    }
}

impl Hub {
    /// Go `Hub.SaveOperator(o)`.
    pub fn save_operator(&self, mut o: Operator) -> anyhow::Result<Operator> {
        o.name = o.name.trim().to_string();
        {
            let mut i = self.mu.lock();
            check_operator(&i.settings.operators, &o)?;
            if !o.id.is_empty() {
                if let Some(existing) = i.settings.operators.iter_mut().find(|x| x.id == o.id) {
                    o.created = existing.created;
                    *existing = o.clone();
                } else {
                    o.id = new_id();
                    o.created = GoTime::now();
                    i.settings.operators.push(o.clone());
                }
            } else {
                o.id = new_id();
                o.created = GoTime::now();
                i.settings.operators.push(o.clone());
            }
        }
        self.save();
        self.each(|v| v.settings_changed());
        Ok(o)
    }

    /// Go `Hub.DeleteOperator(id)`.
    pub fn delete_operator(&self, id: &str) -> anyhow::Result<()> {
        if id.is_empty() {
            anyhow::bail!("no operator to delete");
        }
        for a in self.agents() {
            let was = {
                let mut i = a.mu.lock();
                if i.meta.operator == id {
                    i.meta.operator.clear();
                    true
                } else {
                    false
                }
            };
            if was {
                a.changed();
            }
        }
        self.mu.lock().settings.operators.retain(|o| o.id != id);
        self.save();
        self.each(|v| v.settings_changed());
        operator_store(id).remove_all()
    }

    /// Go `Hub.operatorRunFor(m)`.
    pub fn operator_run_for(&self, m: Meta) -> Option<OperatorRun> {
        if m.operator.is_empty() {
            return None;
        }
        let op = self.settings().operator(&m.operator)?.clone();
        let store = operator_store(&op.id);
        Some(OperatorRun { op, store, meta: m })
    }

    /// Go `Hub.operatorBlock(m, tools)`.
    pub fn operator_block(&self, m: Meta, tools: bool) -> String {
        let is_cloud = m.cloud.is_some();
        let Some(run) = self.operator_run_for(m) else { return String::new() };
        run.block(tools && !is_cloud)
    }

    /// Go `Hub.sessionInstructions(m, tools)`.
    pub fn session_instructions(&self, m: Meta, tools: bool, session_prompt: &str) -> String {
        let base = if tools { session_prompt } else { "" };
        with_operator(base, &self.operator_block(m, tools))
    }
}

/// Go `mcpServer.applyOperator(args)`: resolves `"operator"` in `args` and fills missing
/// `agent`/`model`/`effort`/`host`/`account` defaults from the operator.
pub fn apply_operator(
    settings: &Settings,
    host_label: impl Fn(&str) -> String,
    args: &mut serde_json::Map<String, Value>,
) -> anyhow::Result<Option<Operator>> {
    let ref_ = args.get("operator").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if ref_.is_empty() {
        return Ok(None);
    }
    let Some(o) = settings.operator_named(&ref_).cloned() else {
        anyhow::bail!("no operator named {}", crate::effort::go_quote(&ref_));
    };
    let given = |args: &serde_json::Map<String, Value>, k: &str| -> String {
        args.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string()
    };
    let fill = |args: &mut serde_json::Map<String, Value>, k: &str, v: &str| {
        if given(args, k).is_empty() && !v.is_empty() {
            args.insert(k.to_string(), Value::String(v.to_string()));
        }
    };
    let agent = given(args, "agent").to_lowercase();
    let op_prov = if o.provider.is_empty() { "claude" } else { o.provider.as_str() };
    let ag_prov = if agent.is_empty() { "claude" } else { agent.as_str() };
    if agent.is_empty() || ag_prov == op_prov {
        fill(args, "agent", &o.provider);
        fill(args, "model", &o.model);
        fill(args, "effort", &o.effort);
    }
    let on = given(args, "host");
    if on.is_empty() || (on == host_label("") && o.host.is_empty()) || on == o.host {
        fill(args, "host", &o.host);
        fill(args, "account", &o.account);
    }
    Ok(Some(o))
}

#[cfg(test)]
pub(crate) static OPERATORS_HOME_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operators_need_a_free_name_and_a_known_agency() {
        let others = [("1", "Arthur")];
        assert!(check_operator_fields(others, "", "  ", "").is_err());
        assert!(check_operator_fields(others, "", "Dispatcher", "").is_err());
        assert!(check_operator_fields(others, "", "Ford", "boss").unwrap_err().to_string().contains(r#""boss""#));
        assert_eq!(check_operator_fields(others, "", " arthur ", "").unwrap_err().to_string(), "an operator named Arthur already exists");
        assert!(check_operator_fields(others, "1", "arthur", "advisor").is_ok());
        assert_eq!(operator_mode("x", ""), "default");
        assert_eq!(operator_mode("", "advisor"), "");
        assert_eq!(with_operator("a", ""), "a");
        assert_eq!(with_operator("", "b"), "b");
        assert_eq!(with_operator("a", "b"), "a\n\nb");
    }

    #[test]
    fn hub_saves_deletes_and_builds_operator_prompt_block() {
        let _g = OPERATORS_HOME_TEST_LOCK.lock();
        let dir = tempfile::tempdir().unwrap();
        let prev = set_operators_home_override(Some(dir.path().to_path_buf()));
        let h = Hub::new(Default::default(), "");
        let op = h
            .save_operator(Operator {
                name: "  Arthur  ".into(),
                specialty: "towels".into(),
                agency: AGENCY_AUTONOMOUS.into(),
                provider: "codex".into(),
                model: "heart-of-gold".into(),
                effort: "high".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(!op.id.is_empty() && op.name == "Arthur");
        assert_eq!(h.settings().operator_named("@arthur").unwrap().id, op.id);
        assert_eq!(op.mode(), "acceptEdits");

        let mut args = serde_json::Map::new();
        args.insert("operator".into(), "@arthur".into());
        let applied = apply_operator(&h.settings(), |_| "this Mac".into(), &mut args).unwrap().unwrap();
        assert_eq!(applied.id, op.id);
        assert_eq!(args["agent"], "codex");
        assert_eq!(args["model"], "heart-of-gold");
        assert_eq!(args["effort"], "high");

        let run = h
            .operator_run_for(Meta { id: "s1".into(), title: "Fix tea".into(), operator: op.id.clone(), ..Default::default() })
            .unwrap();
        run.log_start();
        run.store.put(OpMemEntry { body: "Always carry a towel".into(), ..Default::default() }).unwrap();
        let block = run.block(true);
        assert!(block.contains("Always carry a towel") && block.contains("Use the memory tool"));
        assert!(run.block(false).contains("This run cannot write to your memory."));

        assert!(h.delete_operator("").is_err());
        h.delete_operator(&op.id).unwrap();
        assert!(h.settings().operators.is_empty());
        set_operators_home_override(prev);
    }
}
