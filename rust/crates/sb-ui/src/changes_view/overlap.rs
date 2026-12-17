//! Port of the UI portions of overlap.go: detecting live file overlaps across sessions,
//! formatting overlap tooltips, assembling tile flags (overlaps, conflicts, goal cap,
//! brief, script badges), and rendering `FlagRow`.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use caution::{label, panel, px, A};
use sb_core::{Agent, Hub, Snapshot, State};

use crate::icons::{IC_ALERT, IC_BOT, IC_LAYERS, IC_ZAP};
use crate::measure::{icon, icon_w, text_w};
use crate::view::{FlagRow, TileFlag};

/// Port of Go `overlap` (overlap.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overlap {
    pub path: String,
    pub with: String,
}

/// Port of Go `tileFlag` (overlap.go) including the icon glyph field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionFlag {
    pub glyph: String,
    pub color: String,
    pub tip: String,
    pub text: String,
}

impl From<TileFlag> for SessionFlag {
    fn from(f: TileFlag) -> Self {
        Self {
            glyph: f.glyph,
            color: f.color,
            tip: f.tip,
            text: f.text,
        }
    }
}

fn rel_on(host: &str, base: &str, target: &str) -> Option<String> {
    if host.is_empty() {
        let rel = Path::new(target).strip_prefix(Path::new(base)).ok()?;
        let s = rel.to_string_lossy();
        if s.is_empty() || s.starts_with("..") {
            None
        } else {
            Some(s.replace('\\', "/"))
        }
    } else {
        let base = base.trim_end_matches('/');
        let rest = target.strip_prefix(base)?.strip_prefix('/')?;
        if rest.is_empty() || rest.starts_with("..") {
            None
        } else {
            Some(rest.to_string())
        }
    }
}

fn join_on(host: &str, cwd: &str, p: &str) -> String {
    if host.is_empty() {
        if Path::new(p).is_absolute() {
            p.to_string()
        } else {
            Path::new(cwd).join(p).to_string_lossy().into_owned()
        }
    } else if p.starts_with('/') {
        p.to_string()
    } else {
        format!("{}/{p}", cwd.trim_end_matches('/'))
    }
}

/// Port of Go `(a *Agent) liveFiles()`.
pub fn live_files(a: &Arc<Agent>) -> (String, String, HashSet<String>) {
    let inner = a.mu.lock();
    if inner.state == State::Ended || inner.meta.repo.is_empty() {
        return (String::new(), String::new(), HashSet::new());
    }
    let mut files: HashSet<String> = inner.meta.touched.keys().cloned().collect();
    let top = if !inner.meta.worktree.is_empty() {
        inner.meta.worktree.as_str()
    } else {
        inner.meta.repo.as_str()
    };
    for (p, &yes) in &inner.edited {
        if !yes {
            continue;
        }
        if let Some(rel) = rel_on(&inner.meta.host, top, &join_on(&inner.meta.host, &inner.meta.cwd, p)) {
            files.insert(rel);
        }
    }
    (
        format!("{}\0{}", inner.meta.host, inner.meta.repo),
        inner.meta.title.clone(),
        files,
    )
}

/// Port of Go `(h *Hub) overlaps(a)`.
pub fn overlaps(hub: &Arc<Hub>, a: &Arc<Agent>) -> Vec<Overlap> {
    let (repo, _, mine) = live_files(a);
    if mine.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for b in hub.agents() {
        if Arc::ptr_eq(&b, a) {
            continue;
        }
        let (r, title, theirs) = live_files(&b);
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
    out.sort_by(|x, y| x.path.cmp(&y.path).then_with(|| x.with.cmp(&y.with)));
    out
}

/// Port of Go `(h *Hub) touchedChanged(a)`.
pub fn touched_changed(hub: &Arc<Hub>, a: &Arc<Agent>) {
    let (on, repo) = {
        let inner = a.mu.lock();
        (inner.meta.host.clone(), inner.meta.repo.clone())
    };
    if repo.is_empty() {
        return;
    }
    for b in hub.agents() {
        if Arc::ptr_eq(&b, a) {
            continue;
        }
        let same = {
            let inner = b.mu.lock();
            inner.meta.host == on && inner.meta.repo == repo
        };
        if same {
            hub.notify(&b);
        }
    }
}

/// Port of Go `overlapTip(list []overlap) string`.
pub fn overlap_tip(list: &[Overlap]) -> String {
    let mut by: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for o in list {
        by.entry(o.with.as_str()).or_default().push(o.path.clone());
    }
    by.into_iter()
        .map(|(who, paths)| format!("Also edited by {who}: {}", sb_repo::name_some(&paths, 4)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Port of Go `(h *Hub) goalCapped(goal)` (caps.go): checks goal dollar spend against goalCapUSD.
pub fn goal_capped(hub: &Arc<Hub>, goal: &str) -> Option<String> {
    if goal.is_empty() {
        return None;
    }
    let cap = hub.settings().goal_cap_usd;
    if cap <= 0.0 {
        return None;
    }
    let mut spent = 0.0;
    for a in hub.agents() {
        if Arc::ptr_eq(&a, &hub.dispatcher) {
            continue;
        }
        let s = a.snapshot();
        if s.meta.goal == goal && !s.cost_unknown {
            spent += s.cost;
        }
    }
    if spent >= cap {
        Some(format!("${spent:.2} spent of ${cap:.2} cap"))
    } else {
        None
    }
}

/// Port of Go `(h *Hub) sessionFlags(a, s, brief)` (with optional script badges).
pub fn session_flags(
    hub: &Arc<Hub>,
    a: &Arc<Agent>,
    s: &Snapshot,
    brief: bool,
    script_badges: &[TileFlag],
) -> Vec<SessionFlag> {
    let mut out = Vec::new();
    let list = overlaps(hub, a);
    if !list.is_empty() {
        out.push(SessionFlag {
            glyph: IC_LAYERS.to_string(),
            color: "$stNeed".to_string(),
            tip: overlap_tip(&list),
            text: String::new(),
        });
    }
    if !s.conflicts.is_empty() {
        let repo_base = Path::new(&s.meta.repo)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&s.meta.repo);
        out.push(SessionFlag {
            glyph: IC_ALERT.to_string(),
            color: "$stFail".to_string(),
            tip: format!(
                "Merging {} into {} would conflict in {}",
                s.meta.work_branch,
                repo_base,
                sb_repo::name_some(&s.conflicts, 4)
            ),
            text: String::new(),
        });
    }
    if let Some(why) = goal_capped(hub, &s.meta.goal) {
        out.push(SessionFlag {
            glyph: IC_ZAP.to_string(),
            color: "$stNeed".to_string(),
            tip: format!(
                "Goal cap reached: {why}. The dispatcher cannot start or message sessions in it; your own messages still go through."
            ),
            text: String::new(),
        });
    }
    if brief && !s.meta.brief.is_empty() {
        out.push(SessionFlag {
            glyph: IC_BOT.to_string(),
            color: "$inkFaint".to_string(),
            tip: s.meta.brief.clone(),
            text: String::new(),
        });
    }
    out.extend(script_badges.iter().cloned().map(SessionFlag::from));
    out
}

/// Port of Go `(r *flagRow) set(fs []tileFlag)`.
pub fn set_flag_row(r: &mut FlagRow, fs: &[SessionFlag]) {
    let mut key = String::new();
    for f in fs {
        key.push_str(&f.glyph);
        key.push_str(&f.color);
        key.push_str(&f.tip);
        key.push_str(&f.text);
        key.push('\0');
    }
    if key == r.key {
        return;
    }
    r.key = key;
    r.box_.clear();
    r.w = 0.0;
    for (i, f) in fs.iter().enumerate() {
        if !f.text.is_empty() {
            let w = text_w(&f.text, 11.0, false).ceil() + 12.0;
            r.box_.add(
                panel()
                    .w(w)
                    .h(18.0)
                    .radius(9.0)
                    .border(&f.color, 1.0)
                    .tip(&f.tip)
                    .kids([label(&f.text)
                        .font_size(11.0)
                        .color(&f.color)
                        .anchor(A {
                            center_x: px(0.0),
                            center_y: px(0.0),
                            ..A::default()
                        })]),
            );
            r.w += w;
            if i > 0 {
                r.w += 6.0;
            }
            continue;
        }
        let w = icon_w(&f.glyph, 13.0).ceil();
        r.box_.add(icon(&f.glyph, 13.0, &f.color).tip(&f.tip).w(w));
        r.w += w;
        if i > 0 {
            r.w += 6.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sb_core::Meta;
    use std::collections::BTreeMap;

    fn node_tips(n: &caution::Node) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(s) = n.prop_str("tip") {
            if !s.is_empty() {
                out.push(s);
            }
        }
        for c in n.children() {
            out.extend(node_tips(&c));
        }
        out
    }

    #[test]
    fn two_running_sessions_touching_one_file_are_badged_with_the_file_and_each_other() {
        let hub = Hub::new(Default::default(), "");
        let repo = "/tmp/repo-main";
        let mk = |id: &str, title: &str, r: &str, wt: &str, state: State, touched: &[(&str, &str)]| {
            let mut map = BTreeMap::new();
            for (k, v) in touched {
                map.insert((*k).to_string(), (*v).to_string());
            }
            let a = Agent::new(
                Arc::downgrade(&hub),
                Meta {
                    id: id.into(),
                    title: title.into(),
                    cwd: if wt.is_empty() { r.into() } else { wt.into() },
                    repo: r.into(),
                    worktree: wt.into(),
                    touched: map,
                    ..Default::default()
                },
            );
            a.mu.lock().state = state;
            hub.mu.lock().agents.push(a.clone());
            a
        };
        let ford = mk(
            "1",
            "Ford",
            repo,
            "",
            State::Working,
            &[("guide/earth.md", "a"), ("towel.txt", "b")],
        );
        let _arthur = mk(
            "2",
            "Arthur",
            repo,
            "/tmp/wt",
            State::Working,
            &[("guide/earth.md", "c")],
        );
        let elsewhere = mk(
            "3",
            "Marvin",
            "/tmp/other",
            "",
            State::Working,
            &[("guide/earth.md", "d")],
        );
        let _ended = mk("4", "Agrajag", repo, "", State::Ended, &[("towel.txt", "e")]);

        assert_eq!(
            overlaps(&hub, &ford),
            vec![Overlap {
                path: "guide/earth.md".into(),
                with: "Arthur".into()
            }]
        );
        assert!(overlaps(&hub, &elsewhere).is_empty());

        let mut snap = ford.snapshot();
        snap.conflicts = vec!["magrathea/a.txt".into()];
        let flags = session_flags(
            &hub,
            &ford,
            &snap,
            false,
            &[TileFlag {
                glyph: String::new(),
                text: "CI".into(),
                color: "$stReady".into(),
                tip: "Checks green".into(),
            }],
        );
        let mut row = FlagRow::new();
        set_flag_row(&mut row, &flags);
        let tips = node_tips(&row.box_);
        assert!(tips.iter().any(|t| t.contains("Also edited by Arthur: guide/earth.md")));
        assert!(tips.iter().any(|t| t.contains("conflict") && t.contains("magrathea/a.txt")));
        assert!(tips.iter().any(|t| t == "Checks green"));
        assert!(row.w > 0.0);
    }
}
