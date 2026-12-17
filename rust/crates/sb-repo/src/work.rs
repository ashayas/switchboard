use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkIn {
    pub cwd: String,
    pub repo: String,
    pub worktree: String,
    pub work_branch: String,
    pub ignored: Vec<String>,
    pub checkpoints: Vec<String>,
    pub touched: BTreeMap<String, String>,
    pub edited: Vec<String>,
    pub others: Vec<BTreeMap<String, String>>,
}
#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileWork {
    pub path: String,
    pub status: String,
}
#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub struct WorkOut {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
    #[serde(default)]
    pub files: Vec<FileWork>,
    #[serde(default)]
    pub merged: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub left: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub err: String,
}

/// Go `sessionWork` from `work.go`.
#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub struct SessionWork {
    pub session: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub branch: String,
    #[serde(default)]
    pub files: Vec<FileWork>,
    #[serde(default)]
    pub merged: bool,
    #[serde(default, rename = "worktree_left", skip_serializing_if = "String::is_empty")]
    pub left: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(default, rename = "error", skip_serializing_if = "String::is_empty")]
    pub err: String,
}

pub const SESSION_ORIGIN: &str = "session:";

pub fn turn_by_report(by: &str) -> &'static str {
    match by {
        "user" => " after a message from the user",
        "dispatcher" => " after your message",
        "user and dispatcher" => " after messages from you and the user",
        "switchboard" => " after a message from Switchboard",
        "script" => " after a message from the user's script",
        "session" => " after a message from another session",
        "background" => " after its background work reported back",
        _ => "",
    }
}

pub fn turn_by_name(by: &str) -> &'static str {
    match by {
        "user" => "the user",
        "dispatcher" => "you",
        "user and dispatcher" => "you and the user",
        "switchboard" => "Switchboard",
        "script" => "the user's script",
        "session" => "another session",
        "background" => "its background work",
        _ => "",
    }
}

pub fn user_turn(by: &str) -> bool {
    by == "user"
}

/// Go `turnSource(msgs []Queued) string` (from `agent.go`, tested by `work_test.go`).
pub fn turn_source<'a>(froms: impl IntoIterator<Item = &'a str>) -> &'static str {
    let (mut user, mut disp, mut sb, mut scr, mut ses) = (false, false, false, false, false);
    for from in froms {
        if from == "dispatcher" {
            disp = true;
        } else if from == "switchboard" {
            sb = true;
        } else if from.starts_with("script:") {
            scr = true;
        } else if from.starts_with(SESSION_ORIGIN) {
            ses = true;
        } else {
            user = true;
        }
    }
    if user && disp {
        "user and dispatcher"
    } else if scr {
        "script"
    } else if user {
        "user"
    } else if disp {
        "dispatcher"
    } else if ses {
        "session"
    } else if sb {
        "switchboard"
    } else {
        ""
    }
}

pub fn session_work_from(
    session: &str,
    id: &str,
    branch: &str,
    out: WorkOut,
) -> SessionWork {
    SessionWork {
        session: session.into(),
        id: id.into(),
        folder: out.folder,
        branch: branch.into(),
        files: out.files,
        merged: out.merged,
        left: out.left,
        conflicts: out.conflicts,
        err: out.err,
    }
}
impl<R: Runner> Direct<R> {
    fn git_lines(&self, top: &str, input: &str, args: &[&str]) -> Vec<String> {
        match self.run(top, &[], args, input.as_bytes()) {
            Ok(r) if r.code == 0 && !r.cut => String::from_utf8_lossy(&r.out)
                .trim_end_matches('\n')
                .split('\n')
                .map(String::from)
                .collect(),
            _ => vec![],
        }
    }
    fn work_blobs(&self, top: &str, paths: &[String]) -> BTreeMap<String, String> {
        let files: Vec<_> = paths
            .iter()
            .filter(|p| {
                self.runner
                    .stat(&std::path::Path::new(top).join(p).to_string_lossy())
                    .is_ok_and(|dir| !dir)
            })
            .cloned()
            .collect();
        if files.is_empty() {
            return BTreeMap::new();
        }
        let lines = self.git_lines(
            top,
            &(files.join("\n") + "\n"),
            &["hash-object", "--stdin-paths"],
        );
        if lines.len() != files.len() {
            return BTreeMap::new();
        }
        files.into_iter().zip(lines).collect()
    }
    fn blobs_at(&self, top: &str, rev: &str, paths: &[String]) -> BTreeMap<String, String> {
        let input = paths
            .iter()
            .map(|p| format!("{rev}:{p}\n"))
            .collect::<String>();
        let lines = self.git_lines(top, &input, &["cat-file", "--batch-check=%(objectname)"]);
        if lines.len() != paths.len() {
            return BTreeMap::new();
        }
        paths
            .iter()
            .cloned()
            .zip(lines)
            .filter(|(_, s)| !s.contains(' '))
            .collect()
    }
    pub fn hash_edits(&self, cwd: &str, paths: &[String]) -> BTreeMap<String, String> {
        let Ok(top) = self.top(cwd) else {
            return BTreeMap::new();
        };
        let rs: Vec<_> = paths
            .iter()
            .map(|p| self.repo_path(&top, cwd, p))
            .filter(|s| !s.is_empty())
            .collect();
        let now = self.work_blobs(&top, &rs);
        rs.into_iter()
            .map(|r| {
                let v = now.get(&r).cloned().unwrap_or_default();
                (r, v)
            })
            .collect()
    }
    pub fn work(&self, input: &WorkIn) -> WorkOut {
        let mut w = WorkOut::default();
        if let Err(e) = self.runner.reachable() {
            w.err = format!("could not check: {e}");
            return w;
        }
        let Ok(top) = self.top(&input.cwd) else {
            w.err = "not in a git repository".into();
            return w;
        };
        w.folder = top.clone();
        let mut paths: BTreeSet<_> = input.touched.keys().cloned().collect();
        for p in &input.edited {
            let r = self.repo_path(&top, &input.cwd, p);
            if !r.is_empty() {
                paths.insert(r);
            }
        }
        let base = first_checkpoint(&input.checkpoints);
        let from = self.change_base(&top, &input.checkpoints);
        if input.worktree.is_empty() && !from.is_empty() {
            if let Ok(tree) = self.snapshot_tree(&top) {
                if let Ok(diff) =
                    self.git(&top, &["diff", "--name-only", "--no-renames", &from, &tree])
                {
                    for p in diff.lines() {
                        if !input.others.iter().any(|o| o.contains_key(p)) {
                            paths.insert(p.into());
                        }
                    }
                }
            }
        }
        let paths: Vec<_> = paths.into_iter().collect();
        let now = self.work_blobs(&top, &paths);
        let head = self.blobs_at(&top, "HEAD", &paths);
        let landed = if input.repo.is_empty() {
            &top
        } else {
            &input.repo
        };
        let landed_head = self.blobs_at(landed, "HEAD", &paths);
        let at_from = if from.is_empty() {
            BTreeMap::new()
        } else {
            self.blobs_at(&top, &from, &paths)
        };
        let value = |m: &BTreeMap<String, String>, p: &str| m.get(p).cloned().unwrap_or_default();
        let mut merged = true;
        for p in paths {
            let mine = input
                .touched
                .get(&p)
                .cloned()
                .unwrap_or_else(|| value(&now, &p));
            if !from.is_empty() && mine == value(&at_from, &p) {
                continue;
            }
            let committed_since = || {
                if base.is_empty() {
                    return false;
                }
                self.git(
                    &top,
                    &["log", "--format=%H", &format!("{base}..HEAD"), "--", &p],
                )
                .is_ok_and(|cs| cs.lines().any(|c| self.blob_at(&top, c, &p) == mine))
            };
            let status =
                if mine == value(&head, &p) || mine == value(&landed_head, &p) || committed_since()
                {
                    "committed"
                } else if mine == value(&now, &p) {
                    "uncommitted"
                } else {
                    "changed_since"
                };
            merged &= status != "uncommitted";
            w.files.push(FileWork {
                path: p,
                status: status.into(),
            });
        }
        if !input.worktree.is_empty() {
            let wt = Worktree {
                cwd: input.cwd.clone(),
                repo: input.repo.clone(),
                worktree: input.worktree.clone(),
                branch: input.work_branch.clone(),
                ignored: input.ignored.clone(),
            };
            w.left = self
                .leftovers(&wt)
                .unwrap_or_else(|_| "changes Switchboard could not check".into());
            merged &= w.left.is_empty();
            w.conflicts = self.conflicts(&wt).unwrap_or_default();
        }
        w.merged = merged;
        w
    }
}
