//! Port of project.go's logic: project names, project list, and wall filter picks.

use std::path::Path;

use sb_core::types::{Meta, Operator};

pub const FILTER_MAX_W: f64 = 180.0;

/// Go's `projectOf(m Meta)`: base name of Repo (or Cwd if Repo is empty), with " (host)" when remote.
pub fn project_of(m: &Meta) -> String {
    let base = |p: &str| -> String {
        if p.is_empty() {
            return ".".into();
        }
        let trimmed = p.trim_end_matches('/');
        if trimmed.is_empty() {
            return "/".into();
        }
        Path::new(trimmed)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| trimmed.to_string())
    };
    let mut name = if !m.repo.is_empty() { base(&m.repo) } else { base(&m.cwd) };
    if !m.host.is_empty() {
        name.push_str(" (");
        name.push_str(&m.host);
        name.push(')');
    }
    name
}

/// Unique sorted project names across a set of session metas (Go's `View.projects`).
pub fn projects_from<'a>(metas: impl IntoIterator<Item = &'a Meta>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for m in metas {
        let p = project_of(m);
        if !names.contains(&p) {
            names.push(p);
        }
    }
    names.sort();
    names
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilterPick {
    pub title: String,
    pub project: String,
    pub op: String,
    pub checked: bool,
    pub sep: bool,
    pub is_op: bool,
}

/// Go's `filterPicks`.
pub fn filter_picks(projects: &[String], ops: &[Operator], project: &str, op: &str) -> Vec<FilterPick> {
    let mut out = Vec::new();
    if projects.len() >= 2 {
        out.push(FilterPick {
            title: "All projects".into(),
            checked: project.is_empty(),
            ..Default::default()
        });
        for p in projects {
            out.push(FilterPick {
                title: p.clone(),
                project: p.clone(),
                checked: p == project,
                ..Default::default()
            });
        }
    }
    if !ops.is_empty() {
        if !out.is_empty() {
            out.push(FilterPick { sep: true, ..Default::default() });
        }
        out.push(FilterPick {
            title: "All operators".into(),
            is_op: true,
            checked: op.is_empty(),
            ..Default::default()
        });
        for o in ops {
            out.push(FilterPick {
                title: o.name.clone(),
                op: o.id.clone(),
                is_op: true,
                checked: o.id == op,
                ..Default::default()
            });
        }
    }
    out
}

/// Go's `filterLabel`: joins the titles of active (non-empty) checked filters with " · ".
pub fn filter_label(picks: &[FilterPick]) -> String {
    let parts: Vec<&str> = picks
        .iter()
        .filter(|p| p.checked && (!p.project.is_empty() || !p.op.is_empty()))
        .map(|p| p.title.as_str())
        .collect();
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_of_uses_repo_or_cwd_and_host() {
        let m = Meta { cwd: "/home/u/code/heart-of-gold".into(), ..Default::default() };
        assert_eq!(project_of(&m), "heart-of-gold");
        let m = Meta { cwd: "/home/u/code/heart-of-gold/sub".into(), repo: "/home/u/code/heart-of-gold".into(), ..Default::default() };
        assert_eq!(project_of(&m), "heart-of-gold");
        let m = Meta { cwd: "/srv/app".into(), host: "vogsphere".into(), ..Default::default() };
        assert_eq!(project_of(&m), "app (vogsphere)");
    }

    #[test]
    fn filter_picks_and_label() {
        let projects = vec!["alpha".into(), "beta".into()];
        let ops = vec![Operator { id: "op1".into(), name: "Marvin".into(), ..Default::default() }];
        let picks = filter_picks(&projects, &ops, "beta", "op1");
        assert_eq!(filter_label(&picks), "beta · Marvin");
        assert!(picks.iter().any(|p| p.sep));

        let single_proj = filter_picks(&["only".into()], &ops, "", "");
        assert!(!single_proj.iter().any(|p| p.title == "All projects"));
        assert_eq!(filter_label(&single_proj), "");
    }
}
