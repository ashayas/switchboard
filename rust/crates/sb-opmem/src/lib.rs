use anyhow::{ensure, Result};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicI64, Ordering},
};
pub const PROMPT_BUDGET: usize = 16 << 10;
pub const CAP: usize = 64 << 10;
pub const GENERAL: &str = "general";
pub const REPO: &str = "repo";
static MU: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
static CHANGES: AtomicI64 = AtomicI64::new(0);
pub fn changes() -> i64 {
    CHANGES.load(Ordering::Relaxed)
}
#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub id: String,
    pub scope: String,
    pub repo: String,
    pub created: DateTime<Utc>,
    pub updated: DateTime<Utc>,
    pub session: String,
    pub recalls: i32,
    pub body: String,
}
impl Entry {
    pub fn size(&self) -> usize {
        self.body.len()
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Run {
    pub date: DateTime<Utc>,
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
impl Run {
    pub fn line(&self) -> String {
        let mut s = format!(
            "{} {}",
            self.date.with_timezone(&Local).format("%Y-%m-%d"),
            self.title
        );
        if !self.repo.is_empty() {
            s += &format!(" in {}", self.repo)
        }
        if !self.goal.is_empty() {
            s += &format!(", goal {}", self.goal)
        }
        if !self.host.is_empty() {
            s += &format!(", on {}", self.host)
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
            s += &format!(", ${c:.2}")
        }
        s
    }
}
#[derive(Clone)]
pub struct Store {
    pub dir: PathBuf,
}
pub fn open(dir: impl Into<PathBuf>) -> Store {
    Store { dir: dir.into() }
}
impl Store {
    fn entry_path(&self, id: &str) -> Result<PathBuf> {
        ensure!(
            !id.is_empty()
                && id.len() <= 64
                && id
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'),
            "no memory entry {id:?}"
        );
        Ok(self.dir.join("memory").join(format!("{id}.md")))
    }
    pub fn get(&self, id: &str) -> Result<Entry> {
        let path = self.entry_path(id)?;
        let content = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                anyhow::bail!("no memory entry {id:?}")
            }
            Err(e) => return Err(e.into()),
        };
        let mut e = parse_entry(&content);
        e.id = id.into();
        Ok(e)
    }
    pub fn entries(&self) -> Result<Vec<Entry>> {
        let names = match fs::read_dir(self.dir.join("memory")) {
            Ok(x) => x,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e.into()),
        };
        let mut out = vec![];
        for n in names.flatten() {
            if let Some(id) = n.file_name().to_str().and_then(|s| s.strip_suffix(".md")) {
                if let Ok(e) = self.get(id) {
                    out.push(e)
                }
            }
        }
        out.sort_by_key(|e| e.created);
        Ok(out)
    }
    pub fn put(&self, mut e: Entry) -> Result<Entry> {
        let _g = MU.lock();
        e.body = e.body.trim().into();
        ensure!(!e.body.is_empty(), "a memory entry needs text");
        if (e.scope.is_empty() && e.repo.is_empty()) || e.scope == GENERAL {
            e.scope = GENERAL.into();
            e.repo.clear()
        } else if e.scope.is_empty() || e.scope == REPO {
            ensure!(!e.repo.is_empty(), "a repo entry needs a repo");
            e.scope = REPO.into()
        } else {
            anyhow::bail!("unknown scope {:?}; use general or repo", e.scope)
        }
        let now = Utc::now();
        if e.id.is_empty() {
            let mut random = [0; 6];
            use std::io::Read;
            fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
            e.id = random.iter().map(|b| format!("{b:02x}")).collect();
            e.created = now
        } else {
            e.created = self.get(&e.id)?.created
        }
        e.updated = now;
        write_file(&self.entry_path(&e.id)?, format_entry(&e).as_bytes())?;
        CHANGES.fetch_add(1, Ordering::Relaxed);
        Ok(e)
    }
    pub fn delete(&self, id: &str) -> Result<()> {
        let _g = MU.lock();
        let path = self.entry_path(id)?;
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                anyhow::bail!("no memory entry {id:?}")
            }
            Err(e) => return Err(e.into()),
        }
        CHANGES.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
    pub fn recalled(&self, ids: &[String]) -> Result<()> {
        let _g = MU.lock();
        for id in ids {
            if let Ok(mut e) = self.get(id) {
                e.recalls += 1;
                write_file(&self.entry_path(id)?, format_entry(&e).as_bytes())?
            }
        }
        Ok(())
    }
    pub fn size(&self) -> Result<usize> {
        Ok(self.entries()?.iter().map(Entry::size).sum())
    }
    pub fn remove_all(&self) -> Result<()> {
        let _g = MU.lock();
        CHANGES.fetch_add(1, Ordering::Relaxed);
        if self.dir.exists() {
            fs::remove_dir_all(&self.dir)?
        }
        Ok(())
    }
    pub fn add_run(&self, mut r: Run) -> Result<()> {
        let _g = MU.lock();
        if r.date == DateTime::<Utc>::default() {
            r.date = Utc::now()
        }
        private_dir(&self.dir)?;
        let mut o = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.dir.join("runs.jsonl"))?;
        private_file(&o)?;
        writeln!(o, "{}", serde_json::to_string(&r)?)?;
        Ok(())
    }
    pub fn runs(&self) -> Result<Vec<Run>> {
        let b = match fs::read_to_string(self.dir.join("runs.jsonl")) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e.into()),
        };
        Ok(b.lines()
            .filter_map(|s| serde_json::from_str(s).ok())
            .collect())
    }
    pub fn update_run(&self, session: &str, f: impl FnOnce(&mut Run)) -> Result<()> {
        let _g = MU.lock();
        let mut runs = self.runs()?;
        let Some(r) = runs.iter_mut().rev().find(|r| r.session == session) else {
            anyhow::bail!("no run for session {session}")
        };
        f(r);
        let mut b = String::new();
        for r in runs {
            b += &serde_json::to_string(&r)?;
            b.push('\n')
        }
        write_file(&self.dir.join("runs.jsonl"), b.as_bytes())
    }
}
pub fn for_prompt(entries: &[Entry], repo: &str, budget: usize) -> Vec<Entry> {
    let mut picked: Vec<_> = entries
        .iter()
        .filter(|e| e.scope == GENERAL || (!repo.is_empty() && e.repo == repo))
        .cloned()
        .collect();
    picked.sort_by(|a, b| {
        (b.scope == REPO)
            .cmp(&(a.scope == REPO))
            .then(b.updated.cmp(&a.updated))
    });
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
pub fn search(entries: &[Entry], query: &str, limit: usize) -> Vec<Entry> {
    let lower = query.to_lowercase();
    let mut words: Vec<_> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    words.sort();
    words.dedup();
    let mut hits: Vec<_> = entries
        .iter()
        .filter_map(|e| {
            let t = format!("{} {}", e.body, e.repo).to_lowercase();
            let n = words.iter().filter(|w| t.contains(**w)).count();
            if n > 0 || words.is_empty() {
                Some((n, e.clone()))
            } else {
                None
            }
        })
        .collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.updated.cmp(&a.1.updated)));
    if limit > 0 {
        hits.truncate(limit)
    }
    hits.into_iter().map(|(_, e)| e).collect()
}
pub fn remote_key(raw: &str) -> String {
    let s = raw.trim();
    let s = if let Ok(u) = url::Url::parse(s) {
        if let Some(host) = u.host_str() {
            format!("{}/{}", host.to_lowercase(), u.path().trim_matches('/'))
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
pub fn repo_key(origin: &str, host: &str, path: &str) -> String {
    let k = remote_key(origin);
    if !k.is_empty() {
        k
    } else if path.is_empty() {
        String::new()
    } else {
        format!("{}:{path}", if host.is_empty() { "local" } else { host })
    }
}
pub fn format_entry(e: &Entry) -> String {
    let mut s = format!("---\nscope: {}\n", e.scope);
    if !e.repo.is_empty() {
        s += &format!("repo: {}\n", e.repo)
    }
    s += &format!(
        "created: {}\nupdated: {}\n",
        e.created.format("%Y-%m-%dT%H:%M:%SZ"),
        e.updated.format("%Y-%m-%dT%H:%M:%SZ")
    );
    if !e.session.is_empty() {
        s += &format!("session: {}\n", e.session)
    }
    s += &format!("recalls: {}\n---\n{}\n", e.recalls, e.body);
    s
}
pub fn parse_entry(s: &str) -> Entry {
    let mut e = Entry::default();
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
        e.body = body.trim().into()
    } else {
        e.body = s.trim().into()
    }
    if e.scope != REPO {
        e.scope = GENERAL.into();
        e.repo.clear()
    }
    e
}
fn private_dir(p: &Path) -> Result<()> {
    fs::create_dir_all(p)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(p, fs::Permissions::from_mode(0o700))?
    }
    Ok(())
}
fn private_file(f: &fs::File) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(fs::Permissions::from_mode(0o600))?
    }
    Ok(())
}
fn write_file(p: &Path, b: &[u8]) -> Result<()> {
    private_dir(p.parent().unwrap())?;
    let mut t = p.as_os_str().to_owned();
    t.push(".tmp");
    let t = PathBuf::from(t);
    let mut f = fs::File::create(&t)?;
    private_file(&f)?;
    f.write_all(b)?;
    drop(f);
    fs::rename(t, p)?;
    Ok(())
}
