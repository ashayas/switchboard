use crate::diff::{parse_patch_reader, DiffLimits, FileDiff};
use crate::*;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufReader, Read};
use std::process::{Command, Stdio};
use std::time::Duration;

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Patch {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub no_git: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub top: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub base: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub from: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tree: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub text: Vec<u8>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
    #[serde(skip_serializing_if = "is_zero_u64")]
    pub took: u64,
}

pub const ERR_SLOW_DIFF: &str = "git diff took longer than a minute";
pub const PATCH_CAP: usize = 32 << 20;
pub const CHANGE_DELAY: Duration = Duration::from_millis(400);

#[derive(Default, Debug, Clone)]
pub struct Changes {
    pub on: String,
    pub stale: bool,
    pub files: Vec<FileDiff>,
    pub top: String,
    pub base: String,
    pub from: String,
    pub tree: String,
    pub added: usize,
    pub deleted: usize,
    pub no_git: bool,
    pub err: String,
    pub took: Duration,
}

pub fn mark_cut(files: &mut [FileDiff], cut: bool) {
    if cut {
        if let Some(last) = files.last_mut() {
            last.too_large = true;
        }
    }
}

pub fn compute_changes<R: Runner>(
    direct: &Direct<R>,
    on: &str,
    dir: &str,
    checkpoints: &[String],
    lim: DiffLimits,
) -> Changes {
    let mut files = Vec::new();
    let res = if on.is_empty() && direct.runner.is_local() {
        direct.changes_stream(dir, checkpoints, |r| {
            files = parse_patch_reader(BufReader::with_capacity(64 << 10, r), lim);
        })
    } else {
        match direct.changes(dir, checkpoints, PATCH_CAP) {
            Ok(p) => {
                if !p.from.is_empty() {
                    files = parse_patch_reader(BufReader::new(p.text.as_slice()), lim);
                    mark_cut(&mut files, p.cut);
                }
                Ok(p)
            }
            Err(e) => Err(e),
        }
    };
    let p = match res {
        Ok(p) => p,
        Err(e) => {
            return Changes {
                on: on.into(),
                err: e.to_string(),
                ..Default::default()
            };
        }
    };
    if p.no_git {
        return Changes {
            no_git: true,
            ..Default::default()
        };
    }
    if p.from.is_empty() {
        return Changes {
            on: on.into(),
            ..Default::default()
        };
    }
    let added = files.iter().map(|f| f.added).sum();
    let deleted = files.iter().map(|f| f.deleted).sum();
    Changes {
        on: on.into(),
        stale: false,
        files,
        top: p.top,
        base: p.base,
        from: p.from,
        tree: p.tree,
        added,
        deleted,
        no_git: false,
        err: String::new(),
        took: Duration::from_nanos(p.took),
    }
}

/// Pure cache state for per-session changes (port of `changeState`/`changeStore` in `changes.go`).
#[derive(Default, Debug, Clone)]
pub struct ChangeEntry {
    pub changes: Changes,
    pub base: String,
    pub have: bool,
    pub running: bool,
    pub again: bool,
}

#[derive(Default, Debug)]
pub struct ChangeCache {
    entries: BTreeMap<String, ChangeEntry>,
}

impl ChangeCache {
    pub fn get(&self, session_id: &str, current_checkpoints: &[String]) -> Option<Changes> {
        let base = first_checkpoint(current_checkpoints);
        let st = self.entries.get(session_id)?;
        if !st.have || st.base != base {
            return None;
        }
        Some(st.changes.clone())
    }

    pub fn is_known(&self, session_id: &str, current_checkpoints: &[String]) -> bool {
        let base = first_checkpoint(current_checkpoints);
        self.entries
            .get(session_id)
            .is_some_and(|st| (st.have && st.base == base) || st.running)
    }

    pub fn stale_if_offline(&self, session_id: &str) -> Option<Changes> {
        let st = self.entries.get(session_id)?;
        if st.have && st.changes.err.is_empty() && !st.changes.no_git {
            let mut c = st.changes.clone();
            c.stale = true;
            return Some(c);
        }
        None
    }

    pub fn set(&mut self, session_id: &str, c: Changes, running: bool) {
        let base = c.base.clone();
        self.entries.insert(
            session_id.to_owned(),
            ChangeEntry {
                changes: c,
                base,
                have: true,
                running,
                again: false,
            },
        );
    }

    pub fn forget(&mut self, session_id: &str) {
        self.entries.remove(session_id);
    }
}

impl<R: Runner> Direct<R> {
    pub fn change_base(&self, top: &str, checkpoints: &[String]) -> String {
        let cp = first_checkpoint(checkpoints);
        if cp.is_empty()
            || self
                .git(top, &["cat-file", "-e", &format!("{cp}^{{commit}}")])
                .is_err()
        {
            return String::new();
        }
        let up = self.upstream_ref(top);
        if !up.is_empty() {
            if let (Ok(from), Ok(now)) = (
                self.git(top, &["merge-base", cp, &up]),
                self.git(top, &["merge-base", "HEAD", &up]),
            ) {
                if from != now {
                    let mut tree = cp.to_owned();
                    let mut applied = false;
                    for (a, b) in self.upstream_segments(top, &up, &from, &now) {
                        if a == b {
                            continue;
                        }
                        match self.git(
                            top,
                            &[
                                "merge-tree",
                                "--write-tree",
                                &format!("--merge-base={a}"),
                                &tree,
                                &b,
                            ],
                        ) {
                            Ok(t) => {
                                tree = t.lines().next().unwrap_or("").into();
                                applied = true
                            }
                            Err(_) => return format!("{cp}^{{tree}}"),
                        }
                    }
                    if applied {
                        return tree;
                    }
                }
            }
        }
        format!("{cp}^{{tree}}")
    }

    fn upstream_segments(
        &self,
        top: &str,
        up: &str,
        from: &str,
        now: &str,
    ) -> Vec<(String, String)> {
        let ancestor = |a: &str, b: &str| {
            self.git(top, &["merge-base", "--is-ancestor", a, b])
                .is_ok()
        };
        let path = self
            .git(
                top,
                &[
                    "rev-parse",
                    "--path-format=absolute",
                    "--git-path",
                    &format!("logs/{up}"),
                ],
            )
            .unwrap_or_default();
        let bytes = self.runner.read(&path).unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<_> = text.trim().lines().collect();
        let mut pushes = vec![];
        for l in lines.iter().rev().take(100) {
            let (head, msg) = l.split_once('\t').unwrap_or((l, ""));
            let f: Vec<_> = head.split_whitespace().collect();
            if f.len() < 2 || ancestor(f[1], from) {
                break;
            }
            if msg != "update by push" {
                continue;
            }
            pushes.push((
                if f[0].trim_matches('0').is_empty() {
                    from
                } else {
                    f[0]
                }
                .to_owned(),
                f[1].to_owned(),
            ));
        }
        let mut at = from.to_owned();
        let mut segs = vec![];
        for (a, b) in pushes.into_iter().rev() {
            if ancestor(&at, &a) && ancestor(&a, &b) && ancestor(&b, now) {
                segs.push((at, a));
                at = b;
            }
        }
        segs.push((at, now.into()));
        segs
    }

    fn prepare_changes(&self, dir: &str, cps: &[String]) -> Result<(Patch, Option<Vec<String>>)> {
        let Ok(top) = self.top(dir) else {
            return Ok((
                Patch {
                    no_git: true,
                    ..Default::default()
                },
                None,
            ));
        };
        if top.is_empty() {
            return Ok((
                Patch {
                    no_git: true,
                    ..Default::default()
                },
                None,
            ));
        }
        let from = self.change_base(&top, cps);
        if from.is_empty() {
            return Ok((
                Patch {
                    top,
                    ..Default::default()
                },
                None,
            ));
        }
        let tree = self.snapshot_tree(&top)?;
        let argv = vec![
            "git".into(),
            "-C".into(),
            top.clone(),
            "-c".into(),
            "core.quotepath=off".into(),
            "diff".into(),
            "-M".into(),
            "--no-color".into(),
            "--no-ext-diff".into(),
            "--no-textconv".into(),
            "--src-prefix=a/".into(),
            "--dst-prefix=b/".into(),
            from.clone(),
            tree.clone(),
        ];
        Ok((
            Patch {
                top,
                base: first_checkpoint(cps).into(),
                from,
                tree,
                ..Default::default()
            },
            Some(argv),
        ))
    }

    pub fn changes(&self, dir: &str, cps: &[String], max: usize) -> Result<Patch> {
        let start = std::time::Instant::now();
        let (mut p, Some(argv)) = self.prepare_changes(dir, cps)? else {
            return Ok(Patch {
                no_git: self.top(dir).is_err(),
                top: self.top(dir).unwrap_or_default(),
                ..Default::default()
            });
        };
        let cmd = Cmd {
            argv,
            timeout: Duration::from_secs(60),
            max,
            ..Default::default()
        };
        let r = match self.runner.run(cmd) {
            Ok(r) => r,
            Err(e) => {
                let msg = e.to_string();
                if msg.contains("deadline") || msg.contains("did not answer") {
                    anyhow::bail!("{ERR_SLOW_DIFF}");
                }
                return Err(e);
            }
        };
        if r.code != 0 {
            anyhow::bail!("git diff: exit status {}", r.code)
        }
        let capped = if max > 0 && r.out.len() > max {
            &r.out[..max]
        } else {
            &r.out[..]
        };
        p.cut = r.cut || (max > 0 && r.out.len() > max);
        p.text = clip_lines(capped, LINE_CLIP);
        p.took = start.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        Ok(p)
    }

    /// Stream local `git diff` stdout directly to `read` with a 1-minute timeout (Go `Direct.ChangesStream`).
    pub fn changes_stream(
        &self,
        dir: &str,
        cps: &[String],
        read: impl FnOnce(&mut dyn Read),
    ) -> Result<Patch> {
        let start = std::time::Instant::now();
        let (mut p, argv) = self.prepare_changes(dir, cps)?;
        let Some(argv) = argv else {
            return Ok(p);
        };
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut out = child.stdout.take().unwrap();
        let timed_out = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let pid = child.id();
        let to_flag = timed_out.clone();
        let done_flag = done.clone();
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(60);
            while std::time::Instant::now() < deadline {
                if done_flag.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if !done_flag.load(std::sync::atomic::Ordering::Relaxed) {
                to_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                #[cfg(unix)]
                {
                    let _ = Command::new("kill")
                        .args(["-9", &pid.to_string()])
                        .status();
                }
                #[cfg(not(unix))]
                let _ = pid;
            }
        });
        read(&mut out);
        let _ = std::io::copy(&mut out, &mut std::io::sink());
        let status = child.wait()?;
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        if timed_out.load(std::sync::atomic::Ordering::SeqCst) {
            anyhow::bail!("{ERR_SLOW_DIFF}");
        }
        if !status.success() {
            anyhow::bail!("git diff: exit status {}", status.code().unwrap_or(-1));
        }
        p.took = start.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        Ok(p)
    }
}
