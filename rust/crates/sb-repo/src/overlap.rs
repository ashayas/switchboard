//! Session file-overlap and tile flag logic (port of `overlap.go` + path helpers from `hostpath.go`).
use crate::name_some;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Overlap {
    pub path: String,
    pub with: String,
}

#[derive(Clone, Debug, Default)]
pub struct LiveSession {
    pub id: String,
    pub host: String,
    pub repo: String,
    pub worktree: String,
    pub cwd: String,
    pub title: String,
    pub ended: bool,
    pub touched: BTreeSet<String>,
    pub edited: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TileFlag {
    pub glyph: String,
    pub color: String,
    pub tip: String,
    pub text: String,
}

pub fn clean_posix(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let rooted = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if let Some(&last) = parts.last() {
                    if last != ".." {
                        parts.pop();
                    } else if !rooted {
                        parts.push("..");
                    }
                } else if !rooted {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    if rooted {
        format!("/{}", parts.join("/"))
    } else if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    }
}

pub fn clean_remote(p: &str) -> String {
    if p.is_empty() {
        String::new()
    } else {
        clean_posix(p)
    }
}

fn clean_local(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    let mut has_root = false;
    for c in p.components() {
        match c {
            Component::Prefix(pre) => out.push(pre.as_os_str()),
            Component::RootDir => {
                out.push(c.as_os_str());
                has_root = true;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                let can_pop = matches!(out.components().next_back(), Some(Component::Normal(_)));
                if can_pop {
                    out.pop();
                } else if !has_root {
                    out.push("..");
                }
            }
            Component::Normal(s) => out.push(s),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

pub fn join_on(on: &str, dir: &str, p: &str) -> String {
    if on.is_empty() {
        let path = Path::new(p);
        let joined = if path.is_absolute() {
            clean_local(path)
        } else {
            clean_local(&Path::new(dir).join(path))
        };
        return joined.to_string_lossy().into_owned();
    }
    if p.starts_with('/') {
        clean_posix(p)
    } else if dir.is_empty() {
        clean_posix(p)
    } else {
        clean_posix(&format!("{dir}/{p}"))
    }
}

pub fn rel_on(on: &str, dir: &str, p: &str) -> Option<String> {
    if on.is_empty() {
        let d = clean_local(Path::new(dir));
        let q = clean_local(Path::new(p));
        let rel = q.strip_prefix(&d).ok()?;
        let s = rel.to_string_lossy().replace('\\', "/");
        if s == ".." || s.starts_with("../") {
            return None;
        }
        return Some(if s.is_empty() { ".".into() } else { s });
    }
    let d = clean_posix(dir);
    let q = clean_posix(p);
    if q == d {
        Some(".".into())
    } else if d == "/" {
        Some(q.trim_start_matches('/').into())
    } else {
        q.strip_prefix(&format!("{d}/")).map(String::from)
    }
}

pub fn live_files(s: &LiveSession) -> Option<(String, String, BTreeSet<String>)> {
    if s.ended || s.repo.is_empty() {
        return None;
    }
    let mut files = s.touched.clone();
    let top = if s.worktree.is_empty() {
        &s.repo
    } else {
        &s.worktree
    };
    for p in &s.edited {
        if let Some(rel) = rel_on(&s.host, top, &join_on(&s.host, &s.cwd, p)) {
            files.insert(rel);
        }
    }
    Some((format!("{}\0{}", s.host, s.repo), s.title.clone(), files))
}

pub fn overlaps(target: &LiveSession, all: &[LiveSession]) -> Vec<Overlap> {
    let Some((repo, _, mine)) = live_files(target) else {
        return vec![];
    };
    if mine.is_empty() {
        return vec![];
    }
    let mut out = Vec::new();
    for b in all {
        if std::ptr::eq(b, target) || (!target.id.is_empty() && b.id == target.id) {
            continue;
        }
        let Some((r, title, theirs)) = live_files(b) else {
            continue;
        };
        if r != repo {
            continue;
        }
        for p in theirs {
            if mine.contains(&p) {
                out.push(Overlap {
                    path: p,
                    with: title.clone(),
                });
            }
        }
    }
    out.sort();
    out
}

pub fn overlap_tip(list: &[Overlap]) -> String {
    let mut by: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for o in list {
        by.entry(&o.with).or_default().push(o.path.clone());
    }
    by.into_iter()
        .map(|(who, paths)| format!("Also edited by {who}: {}", name_some(&paths, 4)))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn conflict_tip(work_branch: &str, repo: &str, conflicts: &[String]) -> String {
    let base = Path::new(repo)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    format!(
        "Merging {work_branch} into {base} would conflict in {}",
        name_some(conflicts, 4)
    )
}

pub fn goal_cap_tip(why: &str) -> String {
    format!(
        "Goal cap reached: {why}. The dispatcher cannot start or message sessions in it; your own messages still go through."
    )
}

pub fn session_flags(
    overlap_list: &[Overlap],
    work_branch: &str,
    repo: &str,
    conflicts: &[String],
    goal_cap_why: Option<&str>,
    brief: Option<&str>,
    mut badges: Vec<TileFlag>,
) -> Vec<TileFlag> {
    let mut out = Vec::new();
    if !overlap_list.is_empty() {
        out.push(TileFlag {
            glyph: "layers".into(),
            color: "$stNeed".into(),
            tip: overlap_tip(overlap_list),
            text: String::new(),
        });
    }
    if !conflicts.is_empty() {
        out.push(TileFlag {
            glyph: "alert".into(),
            color: "$stFail".into(),
            tip: conflict_tip(work_branch, repo, conflicts),
            text: String::new(),
        });
    }
    if let Some(why) = goal_cap_why {
        out.push(TileFlag {
            glyph: "zap".into(),
            color: "$stNeed".into(),
            tip: goal_cap_tip(why),
            text: String::new(),
        });
    }
    if let Some(brief) = brief.filter(|s| !s.is_empty()) {
        out.push(TileFlag {
            glyph: "bot".into(),
            color: "$inkFaint".into(),
            tip: brief.into(),
            text: String::new(),
        });
    }
    out.append(&mut badges);
    out
}
