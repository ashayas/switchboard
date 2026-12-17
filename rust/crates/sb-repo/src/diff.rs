use crate::{clip_bytes, short_path, LINE_BYTES};
use std::io::{BufRead, Cursor};
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: u8,
    pub old: usize,
    pub new: usize,
    pub text: String,
}
#[derive(Clone, Debug, Default)]
pub struct FileDiff {
    pub path: String,
    pub old_path: String,
    pub status: u8,
    pub added: usize,
    pub deleted: usize,
    pub binary: bool,
    pub too_large: bool,
    pub more: usize,
    pub lines: Vec<DiffLine>,
    pub changed: Vec<DiffLine>,
}
#[derive(Clone, Copy)]
pub struct DiffLimits {
    pub file_lines: usize,
    pub total_lines: usize,
    pub line_bytes: usize,
}
impl Default for DiffLimits {
    fn default() -> Self {
        Self {
            file_lines: 10000,
            total_lines: 100000,
            line_bytes: LINE_BYTES,
        }
    }
}
pub fn hunk_start(line: &str) -> (usize, usize) {
    let f: Vec<_> = line.split_whitespace().collect();
    if f.len() < 3 {
        return (0, 0);
    }
    let num = |s: &str| {
        s.get(1..)
            .unwrap_or("")
            .split(',')
            .next()
            .unwrap_or("")
            .parse()
            .unwrap_or(0)
    };
    (num(f[1]), num(f[2]))
}
pub fn patch_path(s: &str, prefix: &str) -> String {
    let s = crate::stage::unquote(s.trim_end_matches('\t'));
    if s == "/dev/null" {
        String::new()
    } else {
        s.strip_prefix(prefix).unwrap_or(&s).into()
    }
}
pub fn header_path(rest: &str) -> String {
    if rest.starts_with('"') {
        if let Some(i) = rest.find("\" ") {
            return patch_path(&rest[i + 2..], "b/");
        }
    }
    if rest.len() > 5 {
        let n = rest.len() - 5;
        if n % 2 == 0 && rest.starts_with("a/") {
            let at = rest.len() - n / 2;
            if rest.is_char_boundary(at) {
                return rest[at..].into();
            }
        }
    }
    if let Some(i) = rest.rfind(" b/") {
        return rest[i + 3..].into();
    }
    rest.into()
}
pub const LARGE_CHANGE: usize = 1000;

const GENERATED_NAMES: &[&str] = &[
    "go.sum",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "Cargo.lock",
    "poetry.lock",
    "Gemfile.lock",
    "composer.lock",
    "uv.lock",
    "bun.lockb",
];

/// Go `fileFlag` (from `changes_view.go`, tested by `changes_test.go`).
pub fn file_flag(fd: &FileDiff) -> &'static str {
    let base = fd.path.rsplit('/').next().unwrap_or(&fd.path);
    if GENERATED_NAMES.contains(&base)
        || fd.path.starts_with("vendor/")
        || fd.path.contains("/vendor/")
        || fd.path.contains("node_modules/")
        || base.ends_with(".pb.go")
        || base.ends_with("_gen.go")
        || base.ends_with(".gen.go")
        || base.ends_with(".min.js")
        || base.ends_with(".min.css")
        || base.ends_with(".snap")
    {
        return "generated";
    }
    if fd.too_large || fd.added + fd.deleted >= LARGE_CHANGE {
        return "large change";
    }
    ""
}

fn read_capped_line(r: &mut impl BufRead, max: usize) -> std::io::Result<Option<String>> {
    let mut b = Vec::new();
    let mut saw_any = false;
    loop {
        let chunk = r.fill_buf()?;
        if chunk.is_empty() {
            if !saw_any {
                return Ok(None);
            }
            break;
        }
        saw_any = true;
        if let Some(pos) = chunk.iter().position(|&c| c == b'\n') {
            let take_src = if pos > 0 && chunk[pos - 1] == b'\r' {
                &chunk[..pos - 1]
            } else {
                &chunk[..pos]
            };
            let room = max.saturating_sub(b.len());
            if room > 0 {
                b.extend_from_slice(&take_src[..take_src.len().min(room)]);
            }
            r.consume(pos + 1);
            break;
        }
        let room = max.saturating_sub(b.len());
        if room > 0 {
            b.extend_from_slice(&chunk[..chunk.len().min(room)]);
        }
        let len = chunk.len();
        r.consume(len);
    }
    if b.last() == Some(&b'\r') {
        b.pop();
    }
    Ok(Some(String::from_utf8_lossy(&b).into_owned()))
}

pub fn parse_patch(text: &str, lim: DiffLimits) -> Vec<FileDiff> {
    parse_patch_reader(Cursor::new(text.as_bytes()), lim)
}

pub fn parse_patch_reader(mut r: impl BufRead, lim: DiffLimits) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = vec![];
    let (mut in_hunk, mut old, mut new, mut kept) = (false, 0, 0, 0);
    while let Ok(Some(line)) = read_capped_line(&mut r, lim.line_bytes + 1) {
        let line = line.as_str();
        if let Some(rest) = line.strip_prefix("diff --git ") {
            files.push(FileDiff {
                status: b'M',
                path: header_path(rest),
                too_large: kept >= lim.total_lines,
                ..Default::default()
            });
            in_hunk = false;
            continue;
        }
        let Some(f) = files.last_mut() else { continue };
        let mut keep = |l: DiffLine| {
            if f.too_large {
            } else if f.lines.len() >= lim.file_lines {
                f.more += 1
            } else {
                f.lines.push(l);
                kept += 1
            }
        };
        if line.starts_with("@@") {
            in_hunk = true;
            (old, new) = hunk_start(line);
            keep(DiffLine {
                kind: b'@',
                text: clip_bytes(line, lim.line_bytes),
                ..Default::default()
            });
            continue;
        }
        if !in_hunk {
            if line.starts_with("new file mode") {
                f.status = b'A'
            } else if line.starts_with("deleted file mode") {
                f.status = b'D'
            } else if let Some(p) = line.strip_prefix("rename from ") {
                f.status = b'R';
                f.old_path = crate::stage::unquote(p)
            } else if let Some(p) = line.strip_prefix("rename to ") {
                f.path = crate::stage::unquote(p)
            } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
                f.binary = true
            } else if let Some(p) = line.strip_prefix("+++ ") {
                let p = patch_path(p, "b/");
                if !p.is_empty() {
                    f.path = p
                }
            } else if let Some(p) = line.strip_prefix("--- ") {
                let p = patch_path(p, "a/");
                if !p.is_empty() && f.status == b'D' {
                    f.path = p
                }
            }
            continue;
        }
        let line = if line.is_empty() { " " } else { line };
        let kind = line.as_bytes()[0];
        let mut l = DiffLine {
            kind,
            text: clip_bytes(&line[1..], lim.line_bytes),
            ..Default::default()
        };
        match kind {
            b'+' => {
                l.new = new;
                new += 1
            }
            b'-' => {
                l.old = old;
                old += 1
            }
            b' ' => {
                l.old = old;
                l.new = new;
                old += 1;
                new += 1
            }
            b'\\' => {}
            _ => continue,
        }
        keep(l);
        if kind == b'+' {
            f.added += 1
        } else if kind == b'-' {
            f.deleted += 1
        }
    }
    for f in &mut files {
        if f.too_large || f.binary {
            f.lines.clear();
            f.more = 0
        }
    }
    files
}
fn split_lines(s: &str) -> Vec<&str> {
    if s.is_empty() {
        vec![]
    } else {
        s.strip_suffix('\n').unwrap_or(s).split('\n').collect()
    }
}
pub fn lcs_ops(a: &[&str], b: &[&str]) -> Vec<(u8, String)> {
    if a.len().saturating_mul(b.len()) > 1 << 20 {
        return a
            .iter()
            .map(|s| (b'-', s.to_string()))
            .chain(b.iter().map(|s| (b'+', s.to_string())))
            .collect();
    }
    let w = b.len() + 1;
    let mut t = vec![0; (a.len() + 1) * w];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            t[i * w + j] = if a[i] == b[j] {
                t[(i + 1) * w + j + 1] + 1
            } else {
                t[(i + 1) * w + j].max(t[i * w + j + 1])
            }
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut ops = vec![];
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            ops.push((b' ', a[i].into()));
            i += 1;
            j += 1
        } else if i < a.len() && (j == b.len() || t[(i + 1) * w + j] >= t[i * w + j + 1]) {
            ops.push((b'-', a[i].into()));
            i += 1
        } else {
            ops.push((b'+', b[j].into()));
            j += 1
        }
    }
    ops
}
pub fn trim_context(lines: Vec<DiffLine>) -> Vec<DiffLine> {
    let mut near = vec![false; lines.len()];
    for (i, l) in lines.iter().enumerate() {
        if l.kind == b' ' {
            continue;
        }
        for k in i.saturating_sub(3)..=(i + 3).min(lines.len() - 1) {
            near[k] = true
        }
    }
    let mut out = vec![];
    let mut gap = false;
    for (i, l) in lines.into_iter().enumerate() {
        if !near[i] {
            gap = true;
            continue;
        }
        if gap {
            out.push(DiffLine {
                kind: b'@',
                text: "⋯".into(),
                ..Default::default()
            });
            gap = false
        }
        out.push(l)
    }
    if gap {
        out.push(DiffLine {
            kind: b'@',
            text: "⋯".into(),
            ..Default::default()
        })
    }
    out
}
pub fn line_diff(old: &str, new: &str, numbered: bool) -> Vec<DiffLine> {
    let (a, b) = (split_lines(old), split_lines(new));
    let mut pre = 0;
    while pre < a.len() && pre < b.len() && a[pre] == b[pre] {
        pre += 1
    }
    let mut suf = 0;
    while suf < a.len() - pre && suf < b.len() - pre && a[a.len() - 1 - suf] == b[b.len() - 1 - suf]
    {
        suf += 1
    }
    let mut ops: Vec<_> = a[..pre].iter().map(|s| (b' ', s.to_string())).collect();
    ops.extend(lcs_ops(&a[pre..a.len() - suf], &b[pre..b.len() - suf]));
    ops.extend(a[a.len() - suf..].iter().map(|s| (b' ', s.to_string())));
    let (mut o, mut n) = (1, 1);
    let mut out = vec![];
    for (kind, text) in ops {
        let mut l = DiffLine {
            kind,
            text: clip_bytes(&text, LINE_BYTES),
            ..Default::default()
        };
        if numbered {
            if kind != b'+' {
                l.old = o
            }
            if kind != b'-' {
                l.new = n
            }
        }
        if kind != b'+' {
            o += 1
        }
        if kind != b'-' {
            n += 1
        }
        out.push(l)
    }
    trim_context(out)
}
pub fn all_lines(kind: u8, text: &str, numbered: bool) -> Vec<DiffLine> {
    split_lines(text)
        .iter()
        .enumerate()
        .map(|(i, s)| DiffLine {
            kind,
            text: clip_bytes(s, LINE_BYTES),
            old: if numbered && kind != b'+' { i + 1 } else { 0 },
            new: if numbered && kind == b'+' { i + 1 } else { 0 },
        })
        .collect()
}
pub fn edit_file(path: &str, lines: Vec<DiffLine>) -> FileDiff {
    let added = lines.iter().filter(|l| l.kind == b'+').count();
    let deleted = lines.iter().filter(|l| l.kind == b'-').count();
    let changed = lines
        .iter()
        .filter(|l| l.kind == b'+' || l.kind == b'-')
        .take(10000)
        .cloned()
        .collect();
    let keep = lines.len().min(21);
    FileDiff {
        path: path.into(),
        added,
        deleted,
        changed,
        more: lines.len() - keep,
        lines: lines.into_iter().take(keep).collect(),
        ..Default::default()
    }
}
pub fn claude_edit_diff(name: &str, input: &serde_json::Value) -> Vec<FileDiff> {
    let str = |key: &str| input[key].as_str().unwrap_or("");
    let path = str("file_path");
    if path.is_empty() {
        return vec![];
    }
    let lines = match name {
        "Edit" => line_diff(str("old_string"), str("new_string"), false),
        "Write" => all_lines(b'+', str("content"), true),
        "MultiEdit" => {
            let mut out = vec![];
            if let Some(es) = input["edits"].as_array() {
                for (i, e) in es.iter().enumerate() {
                    if es.len() > 1 {
                        out.push(DiffLine {
                            kind: b'@',
                            text: format!("Edit {} of {}", i + 1, es.len()),
                            ..Default::default()
                        })
                    }
                    out.extend(line_diff(
                        e["old_string"].as_str().unwrap_or(""),
                        e["new_string"].as_str().unwrap_or(""),
                        false,
                    ));
                }
            }
            out
        }
        _ => return vec![],
    };
    vec![edit_file(path, lines)]
}
pub fn gemini_diffs(call: &serde_json::Value) -> Vec<FileDiff> {
    call["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["type"] == "diff")
        .filter_map(|c| {
            let path = c["path"].as_str().unwrap_or("");
            if path.is_empty() {
                None
            } else {
                Some(edit_file(
                    path,
                    line_diff(
                        c["oldText"].as_str().unwrap_or(""),
                        c["newText"].as_str().unwrap_or(""),
                        true,
                    ),
                ))
            }
        })
        .collect()
}
pub fn codex_change_diffs(changes: &[serde_json::Value]) -> Vec<FileDiff> {
    let mut out = vec![];
    for c in changes {
        let path = c["path"].as_str().unwrap_or("");
        let diff = c["diff"].as_str().unwrap_or("");
        let kind = c["kind"]
            .as_str()
            .or_else(|| c["kind"]["type"].as_str())
            .unwrap_or("");
        if path.is_empty() || diff.is_empty() {
            continue;
        }
        let lines = match kind {
            "add" => all_lines(b'+', diff, true),
            "delete" => all_lines(b'-', diff, true),
            _ => {
                let fs = parse_patch(
                    &format!("diff --git a/f b/f\n{diff}"),
                    DiffLimits::default(),
                );
                let Some(f) = fs.first() else { continue };
                if f.lines.is_empty() {
                    continue;
                }
                let mut ed = edit_file(path, f.lines.clone());
                ed.added = f.added;
                ed.deleted = f.deleted;
                ed.more += f.more;
                out.push(ed);
                continue;
            }
        };
        out.push(edit_file(path, lines));
    }
    out
}
pub fn diff_totals(ds: &[FileDiff]) -> (usize, usize) {
    ds.iter()
        .fold((0, 0), |(a, d), f| (a + f.added, d + f.deleted))
}
pub fn claude_patch_diff(res: &serde_json::Value) -> Vec<FileDiff> {
    let path = res["filePath"].as_str().unwrap_or("");
    let Some(hunks) = res["structuredPatch"].as_array() else {
        return vec![];
    };
    if path.is_empty() || hunks.is_empty() {
        return vec![];
    }
    let mut lines = vec![];
    for h in hunks {
        let mut o = h["oldStart"].as_u64().unwrap_or(0) as usize;
        let mut n = h["newStart"].as_u64().unwrap_or(0) as usize;
        lines.push(DiffLine {
            kind: b'@',
            text: format!(
                "@@ -{o},{} +{n},{} @@",
                h["oldLines"].as_u64().unwrap_or(0),
                h["newLines"].as_u64().unwrap_or(0)
            ),
            ..Default::default()
        });
        for b in h["lines"].as_array().into_iter().flatten() {
            let s = b.as_str().unwrap_or("");
            if s.is_empty() {
                continue;
            }
            let kind = s.as_bytes()[0];
            let mut l = DiffLine {
                kind,
                text: clip_bytes(&s[1..], LINE_BYTES),
                ..Default::default()
            };
            match kind {
                b'+' => {
                    l.new = n;
                    n += 1
                }
                b'-' => {
                    l.old = o;
                    o += 1
                }
                b' ' => {
                    l.old = o;
                    l.new = n;
                    o += 1;
                    n += 1
                }
                b'\\' => {}
                _ => continue,
            }
            lines.push(l)
        }
    }
    vec![edit_file(path, lines)]
}
pub fn inline_lines(ds: &[FileDiff]) -> (Vec<DiffLine>, bool) {
    let mut lines = vec![];
    let mut more = false;
    for d in ds {
        if ds.len() > 1 {
            lines.push(DiffLine {
                kind: b'@',
                text: short_path(&d.path),
                ..Default::default()
            })
        }
        lines.extend(d.lines.clone());
        more |= d.more > 0
    }
    if lines.len() > 20 {
        lines.truncate(20);
        more = true
    }
    (lines, more)
}
