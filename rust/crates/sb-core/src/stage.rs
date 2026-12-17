//! Port of stage.go: staging one session's changes in a shared checkout, plus
//! `join_on` / `rel_on` path helpers from hostpath.go.

use crate::agent::{Agent, AgentInner};
use crate::hub::Hub;
use crate::types::Meta;
use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Go `joinOn` (hostpath.go).
pub fn join_on(on: &str, dir: &str, p: &str) -> String {
    if on.is_empty() {
        let joined = if Path::new(p).is_absolute() {
            PathBuf::from(p)
        } else {
            Path::new(dir).join(p)
        };
        return crate::place::clean_path(&joined.to_string_lossy());
    }
    if p.starts_with('/') {
        return crate::place::clean_path(p);
    }
    if dir.is_empty() {
        crate::place::clean_path(p)
    } else {
        crate::place::clean_path(&format!("{dir}/{p}"))
    }
}

/// Go `relOn` (hostpath.go).
pub fn rel_on(on: &str, dir: &str, p: &str) -> Option<String> {
    if on.is_empty() {
        let base = Path::new(dir);
        let target = Path::new(p);
        let rel = path_rel(base, target)?;
        let s = rel.to_string_lossy().replace('\\', "/");
        if s == ".." || s.starts_with("../") {
            return None;
        }
        return Some(s);
    }
    let d = crate::place::clean_path(dir);
    let q = crate::place::clean_path(p);
    if q == d {
        return Some(".".into());
    }
    if d == "/" {
        return Some(q.trim_start_matches('/').to_string());
    }
    q.strip_prefix(&format!("{d}/")).map(str::to_string)
}

fn path_rel(base: &Path, target: &Path) -> Option<PathBuf> {
    let base_clean = crate::place::clean_path(&base.to_string_lossy());
    let target_clean = crate::place::clean_path(&target.to_string_lossy());
    let b_comps: Vec<_> = Path::new(&base_clean).components().collect();
    let t_comps: Vec<_> = Path::new(&target_clean).components().collect();
    if b_comps.first() != t_comps.first()
        && matches!(b_comps.first(), Some(Component::RootDir)) != matches!(t_comps.first(), Some(Component::RootDir))
    {
        return None;
    }
    let mut i = 0;
    while i < b_comps.len() && i < t_comps.len() && b_comps[i] == t_comps[i] {
        i += 1;
    }
    let mut out = PathBuf::new();
    for c in &b_comps[i..] {
        if matches!(c, Component::CurDir) {
            continue;
        }
        out.push("..");
    }
    for c in &t_comps[i..] {
        out.push(c.as_os_str());
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    Some(out)
}

impl AgentInner {
    /// Go `a.lineFiles()`.
    pub fn line_files(&self) -> HashSet<String> {
        let mut files = HashSet::new();
        for p in self.claims.files.keys() {
            files.insert(p.clone());
        }
        for p in self.meta.shell.keys() {
            files.insert(p.clone());
        }
        files
    }
}

impl Agent {
    /// Go `a.changedFiles()`.
    pub fn changed_files(&self) -> HashSet<String> {
        let i = self.mu.lock();
        let mut files = HashSet::new();
        for p in i.meta.touched.keys() {
            files.insert(p.clone());
        }
        let top = if !i.meta.worktree.is_empty() {
            i.meta.worktree.as_str()
        } else {
            i.meta.repo.as_str()
        };
        for p in i.line_files() {
            if top.is_empty() {
                files.insert(p);
            } else if let Some(rel) = rel_on(&i.meta.host, top, &p) {
                files.insert(rel);
            }
        }
        files
    }

    /// Go `a.lineClaims()`.
    pub fn line_claims(&self) -> sb_repo::Claims {
        let i = self.mu.lock();
        let mut files: BTreeMap<String, sb_repo::Lines> = BTreeMap::new();
        for (p, l) in &i.claims.files {
            files.insert(p.clone(), l.clone());
        }
        for (p, opt) in &i.meta.shell {
            let Some(l) = opt else { continue };
            let entry = files.entry(p.clone()).or_default();
            entry.added.extend(l.added.clone());
            entry.removed.extend(l.removed.clone());
        }
        sb_repo::Claims { name: i.meta.title.clone(), files }
    }
}

/// Go `canStage`.
pub fn can_stage(m: &Meta) -> bool {
    !m.repo.is_empty() && m.worktree.is_empty() && m.cloud.is_none()
}

impl Hub {
    /// Go `Hub.StageSession`.
    pub fn stage_session(&self, a: &Arc<Agent>) -> anyhow::Result<sb_repo::StageOut> {
        let m = a.snapshot().meta;
        if !can_stage(&m) {
            anyhow::bail!("{} does not work in a shared checkout", m.title);
        }
        let mut others = Vec::new();
        for b in self.agents() {
            if Arc::ptr_eq(&b, a) || Arc::ptr_eq(&b, &self.dispatcher) {
                continue;
            }
            let o = b.snapshot().meta;
            if o.host == m.host && o.repo == m.repo {
                others.push(b.line_claims());
            }
        }
        let me = a.line_claims();
        let out = if m.host.is_empty() {
            sb_repo::Direct::default().stage_session(&m.cwd, &me, &others)?
        } else {
            let host = self
                .hosts()
                .host_for(&m.host)
                .ok_or_else(|| anyhow::anyhow!("{}: host unreachable", m.host))?;
            sb_repo::transport::for_host(host).stage_session(&m.cwd, &me, &others)?
        };
        self.changes().refresh_changes(a);
        Ok(out)
    }
}

/// Go `stagedText`.
pub fn staged_text(title: &str, out: &sb_repo::StageOut) -> String {
    if out.hunks == 0 {
        if !out.edited {
            return format!("Switchboard saw no edits by {title} in this checkout, so there is nothing to stage.");
        }
        if out.staged > 0 && out.committed {
            return format!("Nothing left to stage. {title}'s changes are already staged or already committed.");
        }
        if out.staged > 0 {
            let verb = if out.staged == 1 { "is" } else { "are" };
            return format!(
                "Nothing left to stage. {} by {title} {verb} already staged.",
                plural(out.staged, "change")
            );
        }
        if out.committed {
            return format!("Nothing left to stage. {title}'s changes are already committed.");
        }
        return format!("Nothing left to stage. {title}'s changes are no longer in the files.");
    }
    format!(
        "Staged {} in {} from {title}. Changes by other sessions stay unstaged.",
        plural(out.hunks, "change"),
        plural(out.files, "file")
    )
}

/// Go `plural`.
pub fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}
