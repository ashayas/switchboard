use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub const LINE_BYTES: usize = 2000;
pub fn clip_bytes(s: &str, n: usize) -> String {
    if s.len() < n {
        return s.into();
    }
    let mut cut = n.min(s.len());
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &s[..cut])
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Lines {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub added: BTreeMap<String, bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub removed: BTreeMap<String, bool>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Claims {
    pub name: String,
    pub files: BTreeMap<String, Lines>,
}
impl Claims {
    pub fn add(&mut self, path: &str, kind: u8, text: &str) {
        let l = self.files.entry(path.into()).or_default();
        match kind {
            b'+' => {
                l.added.insert(text.into(), true);
            }
            b'-' => {
                l.removed.insert(text.into(), true);
            }
            _ => {}
        }
    }
}
#[derive(Clone, Debug, Default)]
pub struct Hunk {
    pub head: String,
    pub lines: Vec<String>,
}
impl Hunk {
    pub fn at(&self) -> usize {
        self.head
            .split_whitespace()
            .nth(2)
            .and_then(|s| s.strip_prefix('+'))
            .and_then(|s| s.split(',').next())
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    NotMine,
    Mine,
    Unsure,
}
fn trivial(s: &str) -> bool {
    !s.chars().any(char::is_alphanumeric)
}
fn claims(l: Option<&Lines>, line: &str) -> bool {
    let Some(l) = l else { return false };
    let text = clip_bytes(&line[1..], LINE_BYTES);
    if line.starts_with('+') {
        l.added.get(&text)
    } else {
        l.removed.get(&text)
    }
    .copied()
    .unwrap_or(false)
}
pub fn attribute(
    h: &Hunk,
    me: Option<&Lines>,
    others: &BTreeMap<String, Lines>,
) -> (Verdict, String) {
    let tally = |skip: bool| {
        let (mut mine, mut shared, mut unknown, mut theirs) = (0, 0, 0, Vec::new());
        for line in &h.lines {
            if !(line.starts_with('+') || line.starts_with('-')) || (skip && trivial(&line[1..])) {
                continue;
            }
            let who: Vec<_> = others
                .iter()
                .filter(|(_, l)| claims(Some(l), line))
                .map(|(n, _)| n.clone())
                .collect();
            match (claims(me, line), who.is_empty()) {
                (true, true) => mine += 1,
                (true, false) => shared += 1,
                (false, false) => theirs.extend(who),
                (false, true) => unknown += 1,
            }
        }
        (mine, shared, unknown, theirs)
    };
    let mut t = tally(true);
    if t.0 + t.1 + t.2 + t.3.len() == 0 {
        t = tally(false);
    }
    let (mine, shared, unknown, theirs) = t;
    if mine == 0 && shared == 0 {
        (Verdict::NotMine, String::new())
    } else if !theirs.is_empty() {
        (Verdict::Unsure, theirs[0].clone())
    } else if mine == 0 {
        (Verdict::Unsure, "another session".into())
    } else if unknown > 0 {
        (
            Verdict::Unsure,
            "an edit no session made through its edit tools".into(),
        )
    } else {
        (Verdict::Mine, String::new())
    }
}
#[derive(Default, Debug)]
pub struct FileHunks {
    pub path: String,
    pub header: Vec<String>,
    pub hunks: Vec<Hunk>,
    pub binary: bool,
}
pub(crate) fn unquote(s: &str) -> String {
    // Git uses C-style octal byte escapes, not JSON escapes.
    if !s.starts_with('"') || !s.ends_with('"') {
        return s.into();
    }
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 1;
    while i < b.len() - 1 {
        if b[i] == b'\\' {
            i += 1;
            if (b'0'..=b'7').contains(&b[i]) {
                let mut n = 0u16;
                for _ in 0..3 {
                    if i >= b.len() - 1 || !(b'0'..=b'7').contains(&b[i]) {
                        break;
                    }
                    n = n * 8 + (b[i] - b'0') as u16;
                    i += 1;
                }
                out.push(n as u8);
                continue;
            }
            out.push(match b[i] {
                b'n' => b'\n',
                b't' => b'\t',
                b'r' => b'\r',
                b'a' => 7,
                b'b' => 8,
                b'f' => 12,
                b'v' => 11,
                c => c,
            });
        } else {
            out.push(b[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into()
}
pub fn parse_zero_diff(text: &str) -> Vec<FileHunks> {
    let mut files: Vec<FileHunks> = Vec::new();
    for line in text.strip_suffix('\n').unwrap_or(text).split('\n') {
        if line.starts_with("diff --git ") {
            files.push(FileHunks {
                header: vec![line.into()],
                ..Default::default()
            });
            continue;
        }
        let Some(f) = files.last_mut() else { continue };
        if line.starts_with("@@") {
            f.hunks.push(Hunk {
                head: line.into(),
                lines: vec![],
            });
        } else if let Some(h) = f.hunks.last_mut() {
            h.lines.push(line.into());
        } else if !(line.starts_with("old mode ") || line.starts_with("new mode ")) {
            f.binary |= line.starts_with("Binary files ");
            for (prefix, side) in [("+++ ", "b/"), ("--- ", "a/")] {
                if let Some(p) = line.strip_prefix(prefix) {
                    if p != "/dev/null" && (prefix == "+++ " || f.path.is_empty()) {
                        let p = unquote(p.trim_end_matches('\t'));
                        f.path = p.strip_prefix(side).unwrap_or(&p).into();
                    }
                }
            }
            f.header.push(line.into());
        }
    }
    files
}
fn is_zero(n: &usize) -> bool {
    *n == 0
}
#[derive(Default, Debug, Serialize, Deserialize)]
pub struct StageOut {
    pub files: usize,
    pub hunks: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub staged: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub committed: bool,
}
#[derive(Debug)]
pub struct StageError {
    pub spots: Vec<String>,
}
impl std::fmt::Display for StageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f,"Nothing was staged. Switchboard cannot tell whose change this is in {}{}. Stage those files by hand.", self.spots[..self.spots.len().min(3)].join("; "), if self.spots.len()>3 { format!(" and {} more", self.spots.len()-3) } else { String::new() })
    }
}
impl std::error::Error for StageError {}
impl<R: crate::Runner> crate::Direct<R> {
    pub fn lines_between(
        &self,
        top: &str,
        from: &str,
        to: &str,
    ) -> anyhow::Result<BTreeMap<String, Lines>> {
        let diff = self.raw(
            top,
            &[
                "-c",
                "core.quotePath=false",
                "diff",
                "-U0",
                "--no-color",
                "--no-ext-diff",
                "--no-renames",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                from,
                to,
            ],
        )?;
        let mut c = Claims::default();
        for f in parse_zero_diff(&diff) {
            if f.binary || f.path.is_empty() {
                continue;
            }
            c.add(&f.path, 0, "");
            for h in f.hunks {
                for l in h.lines {
                    if l.starts_with('+') || l.starts_with('-') {
                        c.add(&f.path, l.as_bytes()[0], &clip_bytes(&l[1..], LINE_BYTES))
                    }
                }
            }
        }
        Ok(c.files)
    }
    fn resolve_claims(&self, top: &str, cwd: &str, c: &Claims) -> BTreeMap<String, Lines> {
        let mut out: BTreeMap<String, Lines> = BTreeMap::new();
        for (p, l) in &c.files {
            let r = self.repo_path(top, cwd, p);
            if r.is_empty() {
                continue;
            }
            let entry = out.entry(r).or_default();
            entry.added.extend(l.added.clone());
            entry.removed.extend(l.removed.clone());
        }
        out
    }
    pub fn stage_session(
        &self,
        cwd: &str,
        me: &Claims,
        others: &[Claims],
    ) -> anyhow::Result<StageOut> {
        self.runner.reachable()?;
        let top = self
            .top(cwd)
            .map_err(|_| anyhow::anyhow!("not in a git repository"))?;
        let mine = self.resolve_claims(&top, cwd, me);
        if mine.is_empty() {
            return Ok(StageOut::default());
        }
        let mut out = StageOut {
            edited: true,
            ..Default::default()
        };
        let mut theirs: BTreeMap<String, BTreeMap<String, Lines>> = BTreeMap::new();
        for o in others {
            for (p, l) in self.resolve_claims(&top, cwd, o) {
                theirs.entry(p).or_default().insert(o.name.clone(), l);
            }
        }
        let paths: Vec<_> = mine.keys().map(String::as_str).collect();
        let mut args = vec![
            "-c",
            "core.quotePath=false",
            "diff",
            "-U0",
            "--no-color",
            "--no-ext-diff",
            "--no-renames",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--",
        ];
        args.extend(paths.clone());
        let mut files = parse_zero_diff(&self.raw(&top, &args)?);
        let mut args = vec![
            "-c",
            "core.quotePath=false",
            "ls-files",
            "--others",
            "--exclude-standard",
            "--",
        ];
        args.extend(paths.clone());
        if let Ok(untracked) = self.git(&top, &args) {
            for p in untracked.lines() {
                let r = self.run(
                    &top,
                    &[],
                    &[
                        "diff",
                        "--no-index",
                        "-U0",
                        "--no-color",
                        "--no-ext-diff",
                        "--src-prefix=a/",
                        "--dst-prefix=b/",
                        "--",
                        "/dev/null",
                        p,
                    ],
                    &[],
                )?;
                if r.code > 1 {
                    anyhow::bail!("could not read {p}")
                }
                let mut nf = parse_zero_diff(&String::from_utf8_lossy(&r.out));
                for f in &mut nf {
                    f.path = p.into();
                    f.header.clear();
                }
                files.extend(nf);
            }
        }
        let empty = BTreeMap::new();
        let mut patch = String::new();
        let mut adds = vec![];
        let mut spots = vec![];
        for f in files {
            if f.binary || !mine.contains_key(&f.path) {
                continue;
            }
            let mut picked = vec![];
            for h in &f.hunks {
                let (v, who) =
                    attribute(h, mine.get(&f.path), theirs.get(&f.path).unwrap_or(&empty));
                match v {
                    Verdict::Mine => picked.push(h),
                    Verdict::Unsure => spots.push(format!(
                        "{} near line {}, which {who} also changed",
                        f.path,
                        h.at()
                    )),
                    _ => {}
                }
            }
            if picked.is_empty() {
                continue;
            }
            if f.header.is_empty() {
                if picked.len() == f.hunks.len() {
                    adds.push(f.path);
                    out.files += 1;
                    out.hunks += picked.len();
                }
                continue;
            }
            out.files += 1;
            out.hunks += picked.len();
            patch.push_str(&(f.header.join("\n") + "\n"));
            for h in picked {
                patch.push_str(&format!("{}\n{}\n", h.head, h.lines.join("\n")));
            }
        }
        if !spots.is_empty() {
            return Err(StageError { spots }.into());
        }
        if out.hunks == 0 {
            let mut args = vec![
                "-c",
                "core.quotePath=false",
                "diff",
                "--cached",
                "-U0",
                "--no-color",
                "--no-ext-diff",
                "--no-renames",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                "--",
            ];
            args.extend(paths.clone());
            if let Ok(diff) = self.raw(&top, &args) {
                for f in parse_zero_diff(&diff) {
                    for h in f.hunks {
                        if attribute(&h, mine.get(&f.path), theirs.get(&f.path).unwrap_or(&empty)).0
                            != Verdict::NotMine
                        {
                            out.staged += 1
                        }
                    }
                }
            }
            for p in paths {
                if let Ok(r) = self.run(&top, &[], &["show", &format!("HEAD:{p}")], &[]) {
                    if r.cut {
                        continue;
                    }
                    let head: std::collections::BTreeSet<_> = if r.code == 0 {
                        String::from_utf8_lossy(&r.out)
                            .split('\n')
                            .map(|l| clip_bytes(l, LINE_BYTES))
                            .collect()
                    } else {
                        Default::default()
                    };
                    let l = &mine[p];
                    out.committed |= l.added.keys().any(|s| !trivial(s) && head.contains(s))
                        || l.removed.keys().any(|s| !trivial(s) && !head.contains(s));
                }
            }
            return Ok(out);
        }
        if !patch.is_empty() {
            let r = self.run(
                &top,
                &[],
                &[
                    "apply",
                    "--cached",
                    "--unidiff-zero",
                    "--whitespace=nowarn",
                    "-",
                ],
                patch.as_bytes(),
            )?;
            if r.code != 0 {
                anyhow::bail!("git apply: {}", String::from_utf8_lossy(&r.err).trim())
            }
        }
        if !adds.is_empty() {
            let mut args = vec!["add", "--"];
            args.extend(adds.iter().map(String::as_str));
            self.git(&top, &args)?;
        }
        Ok(out)
    }
}
