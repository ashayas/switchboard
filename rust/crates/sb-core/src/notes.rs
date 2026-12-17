//! Notes an agent attaches to lines it changed, shown beside the diff. Port of notes.go
//! plus the pure note-matching logic from notes_view.go.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use serde_json::{json, Value};

use crate::agent::{new_id, Agent};
use crate::hub::Hub;
use crate::talk::{same_path, squash, DiffLine};
use crate::types::FileDiff;

pub use crate::types::Note;

pub const NOTE_MAX: usize = 400;
pub const NOTE_MARGIN: i64 = 2;
pub const NOTE_MAX_LINES: i64 = 40;
pub const INLINE_DIFF_MAX: usize = 20;
pub const DIFF_MAX_BYTES: usize = 4 << 20;
pub const ANNOTATE_TOOL: &str = "annotate";
pub const ANNOTATE_TOOL_FULL: &str = "mcp__switchboard__annotate";

pub const ANNOTATE_WHY: &str = "Note only a non-obvious why: the reason behind a choice a reviewer would otherwise question. Never describe what the code does; the diff already shows that. Most changes need no note.";

pub const NOTES_PROMPT: &str = "Switchboard shows the user a diff of what you changed, and the annotate tool attaches notes to it. Note only a non-obvious why: the reason behind a choice a reviewer would otherwise question. Never describe what the code does; the diff already shows that. Most changes need no note.";

fn str_prop(desc: &str) -> Value {
    json!({"type": "string", "description": desc})
}

/// The annotate tool's MCP definition. `inputSchema` mirrors mcp.go's obj helper: an object
/// with these properties.
pub fn annotate_tool_def() -> Value {
    let description = format!(
        "Attach a short note to lines you changed in this session. Switchboard shows it beside the diff while the change is reviewed; it is not written to the files. {ANNOTATE_WHY} A note disappears by itself when the lines under it change, so annotate the final code. action write adds a note on path, lines start to end. side new means the lines as they are now; side old means lines you removed, numbered as they were. replace changes the text of note id, and its lines when path is given. delete removes note id. list shows this session's notes with their ids. A note is at most {NOTE_MAX} characters."
    );
    json!({
        "name": ANNOTATE_TOOL,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["write", "replace", "delete", "list"], "description": "Leave out for write."},
                "id": str_prop("The note's id, for replace and delete."),
                "path": str_prop("The file, absolute or relative to your folder."),
                "side": {"type": "string", "enum": ["new", "old"], "description": "new for lines as they are now, old for removed lines. Leave out for new."},
                "start": {"type": "integer", "description": "First line of the range, from 1."},
                "end": {"type": "integer", "description": "Last line of the range. Leave out for one line."},
                "note": str_prop("Why, in one or two sentences."),
            },
        },
    })
}

/// "12" or "12-15".
pub fn note_range(n: &Note) -> String {
    if n.lines.len() <= 1 {
        return n.start.to_string();
    }
    format!("{}-{}", n.start, n.end())
}

/// An integer tool argument; JSON numbers arrive as floats and are truncated like Go's int().
pub fn int_arg(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or_else(|| n.as_f64().map_or(0, |f| f as i64)),
        _ => 0,
    }
}

/// Checks a note's text: not empty and at most [`NOTE_MAX`] characters.
pub fn note_text(s: &str) -> anyhow::Result<String> {
    if s.is_empty() {
        anyhow::bail!("note is empty; write why the change is the way it is");
    }
    let n = s.chars().count();
    if n > NOTE_MAX {
        anyhow::bail!("note is {n} characters and the limit is {NOTE_MAX}; keep only the reason");
    }
    Ok(s.to_string())
}

/// Checks and normalizes the side and range of a note to anchor. Returns (side, start, end).
pub fn check_anchor(path: &str, side: &str, start: i64, end: i64) -> anyhow::Result<(String, i64, i64)> {
    let side = match side {
        "" => "new",
        "new" | "old" => side,
        _ => anyhow::bail!("side {} is neither new nor old", crate::effort::go_quote(side)),
    };
    if path.is_empty() {
        anyhow::bail!("path is missing");
    }
    let end = if end == 0 { start } else { end };
    if start < 1 || end < start {
        anyhow::bail!("lines {start}-{end} are not a range; start is from 1 and end is not before start");
    }
    Ok((side.to_string(), start, end))
}

/// The line numbers in start..=end this session changed on `side` ('+' lines on new, '-' on old).
pub fn changed_lines(lines: &[DiffLine], side: &str, start: i64, end: i64) -> Vec<i64> {
    lines
        .iter()
        .filter_map(|l| match () {
            _ if side == "new" && l.kind == b'+' && l.new >= start && l.new <= end => Some(l.new),
            _ if side == "old" && l.kind == b'-' && l.old >= start && l.old <= end => Some(l.old),
            _ => None,
        })
        .collect()
}

pub fn changed_in(lines: &[DiffLine], side: &str, start: i64, end: i64) -> bool {
    !changed_lines(lines, side, start, end).is_empty()
}

/// Go's splitLines: nothing for "", else the lines without the final newline.
pub fn split_lines(s: &str) -> Vec<String> {
    if s.is_empty() {
        return vec![];
    }
    s.strip_suffix('\n').unwrap_or(s).split('\n').map(str::to_string).collect()
}

/// Where a note's lines are in `src` now, from 1: its own start when they are still there,
/// else the nearest match; 0 when they are gone.
pub fn locate(src: &[String], n: &Note) -> i64 {
    let len = n.lines.len();
    if len == 0 {
        return 0;
    }
    let match_at = |i: i64| i >= 0 && (i as usize) + len <= src.len() && src[i as usize..i as usize + len] == n.lines[..];
    if match_at(n.start - 1) {
        return n.start;
    }
    let mut best = 0i64;
    for i in 0..src.len() as i64 {
        if match_at(i) && (best == 0 || crate::talk::dist(i + 1, n.start) < crate::talk::dist(best, n.start)) {
            best = i + 1;
        }
    }
    best
}

/// The note to save for an anchored range: `changed` must be non-empty (the changed line
/// numbers in start..=end) and `src` the side's whole file. Trims the range to the changes
/// plus a margin and refuses one over [`NOTE_MAX_LINES`].
pub fn trim_note(path: &str, side: &str, start: i64, end: i64, changed: &[i64], src: &[String]) -> anyhow::Result<Note> {
    let lo = start.max(changed[0] - NOTE_MARGIN);
    let hi = end.min(changed[changed.len() - 1] + NOTE_MARGIN);
    if hi - lo + 1 > NOTE_MAX_LINES {
        anyhow::bail!(
            "lines {start}-{end} hold changes over {} lines and a note covers at most {NOTE_MAX_LINES} lines; annotate only the lines the reason is about",
            hi - lo + 1
        );
    }
    Ok(Note {
        path: path.to_string(),
        side: side.to_string(),
        start: lo,
        lines: src[(lo - 1) as usize..hi as usize].to_vec(),
        changed: changed.iter().map(|no| no - lo).collect(),
        ..Default::default()
    })
}

// ---------------------------------------------------------------- diff bridging & changes

pub fn from_repo_diff_line(l: sb_repo::diff::DiffLine) -> DiffLine {
    DiffLine { kind: l.kind, old: l.old as i64, new: l.new as i64, text: l.text }
}

pub fn from_repo_file_diff(fd: sb_repo::diff::FileDiff) -> FileDiff {
    FileDiff {
        path: fd.path,
        old_path: fd.old_path,
        status: fd.status,
        added: fd.added as i64,
        deleted: fd.deleted as i64,
        binary: fd.binary,
        too_large: fd.too_large,
        more: fd.more as i64,
        lines: fd.lines.into_iter().map(from_repo_diff_line).collect(),
        changed: fd.changed.into_iter().map(from_repo_diff_line).collect(),
    }
}

/// Go `shortPath(p)` (agent.go).
pub fn short_path(p: &str) -> String {
    let mut s = p.to_string();
    if let Some(home) = crate::providers::home_dir() {
        let hs = home.to_string_lossy();
        if !hs.is_empty() && s.starts_with(hs.as_ref()) {
            s = format!("~{}", &s[hs.len()..]);
        }
    }
    let sep = std::path::MAIN_SEPARATOR;
    let parts: Vec<&str> = s.split(sep).collect();
    if parts.len() > 4 {
        format!("…{sep}{}", parts[parts.len() - 3..].join(&sep.to_string()))
    } else {
        s
    }
}

/// Go `placedNote`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlacedNote {
    pub note: Note,
    pub at: i64,
    pub last: i64,
}

/// Go `noteSpot` (notes_view.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NoteSpot {
    pub id: String,
    pub text: String,
    pub side: String,
    pub from: usize,
    pub after: usize,
}

/// Go `changes` (changes.go): one session's diff from its first checkpoint plus placed notes.
#[derive(Clone, Debug, Default)]
pub struct Changes {
    pub on: String,
    pub top: String,
    pub base: String,
    pub from: String,
    pub tree: String,
    pub files: Vec<FileDiff>,
    pub notes: Vec<PlacedNote>,
    pub no_git: bool,
    pub cut: bool,
    pub err: String,
}

fn direct_for_host(h: Option<&Hub>, on: &str) -> Option<sb_repo::Direct<sb_repo::transport::HostRunner>> {
    if on.is_empty() {
        return None;
    }
    let host = h?.hosts().host_for(on)?;
    Some(sb_repo::Direct { runner: sb_repo::transport::HostRunner(host) })
}

impl Changes {
    /// Go `changes.find(paths, side)`.
    pub fn find(&self, paths: &[String], side: &str) -> Option<&FileDiff> {
        for p in paths {
            for fd in &self.files {
                if fd.path == *p || (side == "old" && fd.old_path == *p) {
                    return Some(fd);
                }
            }
        }
        None
    }

    /// Go `changes.source(fd, side)`.
    pub fn source(&self, h: Option<&Hub>, fd: &FileDiff, side: &str) -> anyhow::Result<Vec<String>> {
        let show = |spec: &str| -> anyhow::Result<String> {
            if self.on.is_empty() {
                sb_repo::Direct::default().show(&self.top, spec)
            } else if let Some(d) = direct_for_host(h, &self.on) {
                d.show(&self.top, spec)
            } else {
                anyhow::bail!("{} is not connected", self.on)
            }
        };
        if side == "old" {
            if fd.status == b'A' {
                anyhow::bail!("{} is new in this session, so it has no old side", fd.path);
            }
            let p = if fd.old_path.is_empty() { &fd.path } else { &fd.old_path };
            let out = show(&format!("{}:{p}", self.from))
                .map_err(|e| anyhow::anyhow!("read the old {p}: {e}"))?;
            return Ok(split_lines(&out));
        }
        if fd.status == b'D' {
            anyhow::bail!("{} was deleted; annotate its removed lines with side old", fd.path);
        }
        let out = show(&format!("{}:{}", self.tree, fd.path))
            .map_err(|e| anyhow::anyhow!("read {}: {e}", fd.path))?;
        Ok(split_lines(&out))
    }
}

/// Go `computeChanges(on, dir, cps, lim)`.
pub fn compute_changes(
    h: Option<&Hub>,
    on: &str,
    dir: &str,
    cps: &[String],
    lim: sb_repo::diff::DiffLimits,
) -> Changes {
    let res = if on.is_empty() {
        sb_repo::Direct::default().changes(dir, cps, DIFF_MAX_BYTES)
    } else if let Some(d) = direct_for_host(h, on) {
        d.changes(dir, cps, DIFF_MAX_BYTES)
    } else {
        Err(anyhow::anyhow!("{on} is not connected"))
    };
    match res {
        Err(e) => Changes { on: on.to_string(), err: e.to_string(), ..Default::default() },
        Ok(p) => {
            let text = String::from_utf8_lossy(&p.text);
            let files = sb_repo::diff::parse_patch(&text, lim)
                .into_iter()
                .map(from_repo_file_diff)
                .collect();
            Changes {
                on: on.to_string(),
                top: p.top,
                base: p.base,
                from: p.from,
                tree: p.tree,
                files,
                notes: Vec::new(),
                no_git: p.no_git,
                cut: p.cut,
                err: String::new(),
            }
        }
    }
}

/// Go `placeNotes(notes, c)`.
pub fn place_notes(h: Option<&Hub>, notes: &[Note], c: &Changes) -> (Vec<PlacedNote>, HashSet<String>) {
    let mut shown = Vec::new();
    let mut gone = HashSet::new();
    let mut srcs: HashMap<(String, String), Vec<String>> = HashMap::new();
    for n in notes {
        let Some(fd) = c.find(std::slice::from_ref(&n.path), "new") else {
            gone.insert(n.id.clone());
            continue;
        };
        if fd.binary || fd.too_large {
            continue;
        }
        let key = (fd.path.clone(), n.side.clone());
        let src = srcs
            .entry(key)
            .or_insert_with(|| c.source(h, fd, &n.side).unwrap_or_default());
        let at = locate(src, n);
        let last = at + n.lines.len() as i64 - 1;
        if at > 0 && !changed_in(&fd.lines, &n.side, at, last) && fd.more > 0 {
            continue;
        }
        if at == 0 || !changed_in(&fd.lines, &n.side, at, last) {
            gone.insert(n.id.clone());
            continue;
        }
        shown.push(PlacedNote { note: n.clone(), at, last });
    }
    (shown, gone)
}

/// Go `onSide(l, side)` (notes_view.go).
pub fn on_side(l: &DiffLine, side: &str) -> Option<i64> {
    if side == "new" && (l.kind == b'+' || l.kind == b' ') {
        Some(l.new)
    } else if side == "old" && (l.kind == b'-' || l.kind == b' ') {
        Some(l.old)
    } else {
        None
    }
}

/// Go `changeSpots(fd, notes)` (notes_view.go).
pub fn change_spots(fd: &FileDiff, notes: &[PlacedNote]) -> Vec<NoteSpot> {
    let mut out = Vec::new();
    for n in notes {
        if n.note.path != fd.path {
            continue;
        }
        let mut from: Option<usize> = None;
        let mut after: usize = 0;
        for (i, l) in fd.lines.iter().enumerate() {
            if let Some(no) = on_side(l, &n.note.side) {
                if no >= n.at && no <= n.last {
                    if from.is_none() {
                        from = Some(i);
                    }
                    after = i;
                }
            }
        }
        if let Some(from) = from {
            out.push(NoteSpot {
                id: n.note.id.clone(),
                text: n.note.text.clone(),
                side: n.note.side.clone(),
                from,
                after,
            });
        }
    }
    out
}

/// Go `matchNote(lines, n)` (notes_view.go).
pub fn match_note(lines: &[DiffLine], n: &PlacedNote) -> Option<NoteSpot> {
    let changed = if n.note.side == "old" { b'-' } else { b'+' };
    let want: Vec<usize> = if n.note.changed.is_empty() {
        (0..n.note.lines.len()).collect()
    } else {
        n.note.changed.iter().filter_map(|&k| usize::try_from(k).ok()).collect()
    };
    if want.is_empty() {
        return None;
    }
    let lo = want[0];
    let hi = want[want.len() - 1];
    if hi >= n.note.lines.len() {
        return None;
    }
    let lim = sb_repo::diff::DiffLimits::default();
    let core: Vec<String> = n.note.lines[lo..=hi]
        .iter()
        .map(|s| squash(&sb_repo::clip_bytes(s, lim.line_bytes)))
        .collect();
    let mut run: Vec<usize> = Vec::new();
    let try_run = |run: &[usize]| -> Option<NoteSpot> {
        let mut i = 0;
        while i + core.len() <= run.len() {
            let mut ok = true;
            for (k, s) in core.iter().enumerate() {
                let l = &lines[run[i + k]];
                if squash(&l.text) != *s || (want.contains(&(lo + k)) && l.kind != changed) {
                    ok = false;
                    break;
                }
            }
            if ok {
                return Some(NoteSpot {
                    id: n.note.id.clone(),
                    text: n.note.text.clone(),
                    side: n.note.side.clone(),
                    from: run[i],
                    after: run[i + core.len() - 1],
                });
            }
            i += 1;
        }
        None
    };
    for (i, l) in lines.iter().enumerate() {
        if l.kind == b'@' {
            if let Some(sp) = try_run(&run) {
                return Some(sp);
            }
            run.clear();
            continue;
        }
        if on_side(l, &n.note.side).is_some() {
            run.push(i);
        }
    }
    try_run(&run)
}

/// Go `inlineSpots(ds, notes)` (notes_view.go).
pub fn inline_spots(ds: &[FileDiff], notes: &[PlacedNote]) -> (Vec<DiffLine>, Vec<NoteSpot>, bool) {
    let mut lines: Vec<DiffLine> = Vec::new();
    let mut spots: Vec<NoteSpot> = Vec::new();
    let mut more = false;
    for d in ds {
        if ds.len() > 1 {
            lines.push(DiffLine { kind: b'@', text: short_path(&d.path), ..Default::default() });
        }
        for n in notes {
            if !same_path(&d.path, &n.note.path) {
                continue;
            }
            if let Some(mut sp) = match_note(&d.lines, n) {
                sp.from += lines.len();
                sp.after += lines.len();
                spots.push(sp);
            }
        }
        lines.extend(d.lines.iter().cloned());
        more = more || d.more > 0;
    }
    if lines.len() > INLINE_DIFF_MAX {
        lines.truncate(INLINE_DIFF_MAX);
        more = true;
    }
    spots.retain(|sp| sp.after < lines.len());
    (lines, spots, more)
}

// ---------------------------------------------------------------- Hub / Agent methods & change cache

struct ChangeState {
    c: Changes,
    base: String,
}

fn change_store() -> &'static Mutex<HashMap<u64, ChangeState>> {
    static S: OnceLock<Mutex<HashMap<u64, ChangeState>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

impl Agent {
    /// Go `Agent.Annotate(args)`.
    pub fn annotate(self: &Arc<Self>, args: &serde_json::Map<String, Value>) -> anyhow::Result<String> {
        let str_arg = |k: &str| -> String {
            args.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string()
        };
        let action = str_arg("action");
        match action.as_str() {
            "" | "write" => {
                let text = note_text(&str_arg("note"))?;
                let mut n = self.anchor_note(
                    &str_arg("path"),
                    &str_arg("side"),
                    int_arg(args.get("start")),
                    int_arg(args.get("end")),
                )?;
                n.id = new_id()[..8].to_string();
                n.text = text;
                let msg = format!("noted {} on {}:{}", n.id, n.path, note_range(&n));
                self.edit_notes(move |mut ns| {
                    ns.push(n);
                    ns
                });
                Ok(msg)
            }
            "replace" => {
                let id = str_arg("id");
                if self.dismissed(&id) {
                    anyhow::bail!("the user dismissed note {id}; do not write it again");
                }
                let Some(old) = self.find_note(&id) else {
                    anyhow::bail!("this session has no note {}; list shows its notes", crate::effort::go_quote(&id));
                };
                let text = note_text(&str_arg("note"))?;
                let mut n = if !str_arg("path").is_empty() {
                    self.anchor_note(
                        &str_arg("path"),
                        &str_arg("side"),
                        int_arg(args.get("start")),
                        int_arg(args.get("end")),
                    )?
                } else {
                    old
                };
                n.id = id.clone();
                n.text = text;
                let msg = format!("replaced {id} on {}:{}", n.path, note_range(&n));
                self.edit_notes(move |mut ns| {
                    for x in &mut ns {
                        if x.id == id {
                            *x = n.clone();
                        }
                    }
                    ns
                });
                Ok(msg)
            }
            "delete" => {
                let id = str_arg("id");
                if self.dismissed(&id) {
                    anyhow::bail!("the user already dismissed note {id}");
                }
                if self.find_note(&id).is_none() {
                    anyhow::bail!("this session has no note {}; list shows its notes", crate::effort::go_quote(&id));
                }
                self.drop_notes(&[id.as_str()]);
                Ok(format!("deleted {id}"))
            }
            "list" => {
                let notes = self.snapshot().meta.notes;
                if notes.is_empty() {
                    return Ok("This session has no notes.".into());
                }
                let mut b = String::new();
                for n in notes {
                    b += &format!("{} {}:{} ({}): {}\n", n.id, n.path, note_range(&n), n.side, n.text);
                }
                Ok(b)
            }
            _ => anyhow::bail!("unknown action {}; use write, replace, delete or list", crate::effort::go_quote(&action)),
        }
    }

    /// Go `Agent.findNote(id)`.
    pub fn find_note(&self, id: &str) -> Option<Note> {
        self.mu.lock().meta.notes.iter().find(|n| n.id == id).cloned()
    }

    /// Go `Agent.editNotes(fn)`.
    pub fn edit_notes(self: &Arc<Self>, f: impl FnOnce(Vec<Note>) -> Vec<Note>) {
        {
            let mut i = self.mu.lock();
            let cur = i.meta.notes.clone();
            i.meta.notes = f(cur);
        }
        if let Some(h) = self.hub() {
            h.save();
            h.each(|v| v.changes_ready(self));
        }
    }

    /// Go `Agent.DismissNote(id)`.
    pub fn dismiss_note(self: &Arc<Self>, id: &str) {
        {
            let mut i = self.mu.lock();
            let found: Vec<Note> = i.meta.notes.iter().filter(|n| n.id == id).cloned().collect();
            i.meta.dismissed.extend(found);
        }
        self.drop_notes(&[id]);
    }

    /// Go `Agent.dismissed(id)`.
    pub fn dismissed(&self, id: &str) -> bool {
        self.mu.lock().meta.dismissed.iter().any(|n| n.id == id)
    }

    /// Go `Agent.dropNotes(ids...)`.
    pub fn drop_notes(self: &Arc<Self>, ids: &[&str]) {
        self.edit_notes(|mut ns| {
            ns.retain(|n| !ids.contains(&n.id.as_str()));
            ns
        });
    }

    /// Go `Agent.SetNotesHidden(on)`.
    pub fn set_notes_hidden(self: &Arc<Self>, on: bool) {
        self.mu.lock().meta.notes_hidden = on;
        if let Some(h) = self.hub() {
            h.save();
            h.each(|v| v.changes_ready(self));
        }
    }

    /// Go `Agent.anchorNote(path, side, start, end)`.
    pub fn anchor_note(&self, path: &str, side: &str, start: i64, end: i64) -> anyhow::Result<Note> {
        let (side, start, end) = check_anchor(path, side, start, end)?;
        let (on, dir, cps, dismissed) = {
            let i = self.mu.lock();
            (i.meta.host.clone(), i.meta.cwd.clone(), i.meta.checkpoints.clone(), i.meta.dismissed.clone())
        };
        let hub = self.hub();
        let c = compute_changes(hub.as_deref(), &on, &dir, &cps, sb_repo::diff::DiffLimits::default());
        if c.no_git {
            anyhow::bail!("this folder is not in a git repository, so Switchboard has no diff to annotate");
        }
        if !c.err.is_empty() {
            anyhow::bail!("Switchboard could not read the diff: {}", c.err);
        }
        if c.base.is_empty() {
            anyhow::bail!("Switchboard has no checkpoint for this session yet, so it has no diff to annotate");
        }
        let paths = sb_repo::diff_paths(&c.top, &dir, path, sb_repo::real_path);
        let Some(fd) = c.find(&paths, &side) else {
            anyhow::bail!("{path} is not in this session's diff; annotate only lines this session changed");
        };
        if fd.binary || fd.too_large {
            anyhow::bail!("{} is too large or binary for Switchboard to show, so a note on it is not shown", fd.path);
        }
        let src = c.source(hub.as_deref(), fd, &side)?;
        if end as usize > src.len() {
            anyhow::bail!("lines {start}-{end} run past the end of {}, which has {} lines on side {side}", fd.path, src.len());
        }
        let changed = changed_lines(&fd.lines, &side, start, end);
        if changed.is_empty() {
            let verb = if side == "old" { "removed" } else { "added or changed" };
            anyhow::bail!("lines {start}-{end} of {} hold no line this session {verb}; annotate only lines this session changed", fd.path);
        }
        let note = trim_note(&fd.path, &side, start, end, &changed, &src)?;
        let lo = note.start;
        let hi = note.end();
        for d in &dismissed {
            if d.path != fd.path || d.side != side {
                continue;
            }
            let at = locate(&src, d);
            if at > 0 && at <= hi && at + d.lines.len() as i64 - 1 >= lo {
                anyhow::bail!(
                    "the user dismissed a note on lines {}-{} of {}; do not annotate these lines again",
                    at,
                    at + d.lines.len() as i64 - 1,
                    fd.path
                );
            }
        }
        Ok(note)
    }
}

impl Hub {
    /// Go `Hub.computeFor(a)` (changes.go): computes the session's diff, settles its notes and talks.
    pub fn compute_for(&self, a: &Arc<Agent>) -> Changes {
        let (on, dir, cps, read) = {
            let i = a.mu.lock();
            (i.meta.host.clone(), i.meta.cwd.clone(), i.meta.checkpoints.clone(), i.meta.notes.clone())
        };
        let c = compute_changes(Some(self), &on, &dir, &cps, sb_repo::diff::DiffLimits::default());
        let c = self.settle_notes(a, &read, c);
        self.settle_talks(a, &c);
        c
    }

    /// Go `Hub.settleNotes(a, read, c)`.
    pub fn settle_notes(&self, a: &Arc<Agent>, read: &[Note], mut c: Changes) -> Changes {
        if c.no_git || !c.err.is_empty() {
            return c;
        }
        let (shown, gone) = place_notes(Some(self), read, &c);
        c.notes = shown.clone();
        let dismissed = a.mu.lock().meta.dismissed.clone();
        let (_, lapsed) = place_notes(Some(self), &dismissed, &c);
        let mut moved: HashMap<String, i64> = HashMap::new();
        for p in &shown {
            if p.at != p.note.start {
                moved.insert(p.note.id.clone(), p.at);
            }
        }
        let was: HashMap<&str, &Note> = read.iter().map(|n| (n.id.as_str(), n)).collect();
        let edited = {
            let mut i = a.mu.lock();
            let mut next = Vec::with_capacity(i.meta.notes.len());
            let mut edited = false;
            for mut n in i.meta.notes.clone() {
                let same = was.get(n.id.as_str()).is_some_and(|old| {
                    old.text == n.text
                        && old.path == n.path
                        && old.side == n.side
                        && old.start == n.start
                        && old.lines == n.lines
                });
                if same && gone.contains(&n.id) {
                    edited = true;
                    continue;
                }
                if same {
                    if let Some(&at) = moved.get(&n.id) {
                        if at != 0 {
                            n.start = at;
                            edited = true;
                        }
                    }
                }
                next.push(n);
            }
            if edited {
                i.meta.notes = next;
            }
            if i.meta.dismissed.iter().any(|n| lapsed.contains(&n.id)) {
                i.meta.dismissed.retain(|n| !lapsed.contains(&n.id));
                edited = true;
            }
            edited
        };
        if edited {
            self.save();
        }
        c
    }

    /// Caches a computed [`Changes`] snapshot for `a` (Go `changeStore[a]`).
    pub fn store_changes(&self, a: &Arc<Agent>, c: Changes) {
        let base = c.base.clone();
        change_store().lock().insert(a.uid, ChangeState { c, base });
    }

    /// Go `Hub.forgetChanges(a)`.
    pub fn forget_changes(&self, a: &Arc<Agent>) {
        change_store().lock().remove(&a.uid);
    }

    /// Go `Hub.changesOf(a)`: returns cached changes, filtering notes to those still on `a.meta.notes`.
    pub fn changes_of(&self, a: &Arc<Agent>) -> Option<Changes> {
        let (base, notes) = {
            let i = a.mu.lock();
            (sb_repo::first_checkpoint(&i.meta.checkpoints).to_string(), i.meta.notes.clone())
        };
        let mut c = {
            let store = change_store().lock();
            let st = store.get(&a.uid)?;
            if st.base != base {
                return None;
            }
            st.c.clone()
        };
        c.notes.retain(|p| notes.iter().any(|n| n.id == p.note.id));
        Some(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    // The text check of TestNotesOverFourHundredCharactersAreRefused; the tool round trip
    // runs once the hub and changes are ported.
    #[test]
    fn notes_over_four_hundred_characters_are_refused() {
        assert!(note_text(&"é".repeat(400)).is_ok(), "400 characters, not bytes, are allowed");
        let err = note_text(&"x".repeat(401)).unwrap_err().to_string();
        assert!(err.contains("401") && err.contains("400"), "{err}");
        assert!(note_text("").is_err());
    }

    #[test]
    fn a_note_follows_its_lines_when_lines_above_are_added() {
        let n = Note { start: 2, lines: s(&["b", "c"]), ..Default::default() };
        assert_eq!(locate(&s(&["a", "b", "c"]), &n), 2);
        assert_eq!(locate(&s(&["new", "a", "b", "c"]), &n), 3);
        assert_eq!(locate(&s(&["b", "c", "x", "x", "b", "c"]), &Note { start: 4, ..n.clone() }), 5);
        assert_eq!(locate(&s(&["a", "B", "c"]), &n), 0, "the code under it changed");
        assert_eq!(locate(&s(&["a"]), &Note::default()), 0);
    }

    #[test]
    fn anchors_are_checked_and_trimmed_to_the_change() {
        assert!(check_anchor("f", "both", 1, 1).is_err());
        assert!(check_anchor("", "", 1, 1).is_err());
        assert!(check_anchor("f", "", 3, 2).is_err());
        assert_eq!(check_anchor("f", "", 3, 0).unwrap(), ("new".to_string(), 3, 3));
        let lines = vec![
            DiffLine { kind: b'+', old: 0, new: 10, text: "x".into() },
            DiffLine { kind: b'-', old: 9, new: 0, text: "y".into() },
        ];
        assert_eq!(changed_lines(&lines, "new", 1, 20), [10]);
        assert_eq!(changed_lines(&lines, "old", 1, 20), [9]);
        assert!(!changed_in(&lines, "new", 1, 9));
        let src: Vec<String> = (1..=60).map(|i| i.to_string()).collect();
        let n = trim_note("f", "new", 1, 60, &[10], &src).unwrap();
        assert_eq!((n.start, n.lines.len(), n.changed.clone()), (8, 5, vec![2]));
        assert_eq!(note_range(&n), "8-12");
        assert!(trim_note("f", "new", 1, 60, &[5, 50], &src).is_err());
        assert_eq!(split_lines("a\nb\n"), ["a", "b"]);
        assert!(split_lines("").is_empty());
        assert_eq!(int_arg(Some(&json!(3.9))), 3);
        assert_eq!(int_arg(Some(&json!("3"))), 0);
        assert_eq!(annotate_tool_def()["name"], "annotate");
    }

    // ---------------------------------------------------------------- notes_test.go parity

    const DRIVE_BEFORE: &str = "package drive\n\nimport \"time\"\n\ntype Config struct {\n\tJumpMinutes int\n}\n\nfunc Jump(cfg Config) time.Duration {\n\treturn time.Duration(cfg.JumpMinutes) * time.Second\n}\n";
    const DRIVE_PATH: &str = "src/drive/improbability.go";
    const MINUTES_WHY: &str = "The config field is in minutes; the Vogon spec says seconds but every caller passes minutes.";

    fn drive_after() -> String {
        DRIVE_BEFORE.replacen("time.Second", "time.Minute", 1)
    }

    fn init_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        let run = |args: &[&str]| {
            let st = std::process::Command::new("git")
                .arg("-C")
                .arg(p)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "t@e.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "t@e.com")
                .output()
                .unwrap();
            assert!(st.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&st.stderr));
        };
        run(&["init", "-q"]);
        std::fs::create_dir_all(p.join("magrathea")).unwrap();
        std::fs::write(p.join("magrathea/a.txt"), "one").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "init"]);
        dir
    }

    fn must_checkpoint(dir: &str, id: &str) -> String {
        sb_repo::Direct::default()
            .checkpoint(dir, &sb_repo::checkpoint_ref(id, 0))
            .unwrap()
    }

    fn wall_session(h: &Arc<Hub>, mut m: crate::types::Meta) -> Arc<Agent> {
        if m.id.is_empty() {
            m.id = new_id();
        }
        let a = Agent::new(Arc::downgrade(h), m);
        h.mu.lock().agents.push(a.clone());
        a
    }

    struct DriveFixture {
        _repo: tempfile::TempDir,
        _state_dir: tempfile::TempDir,
        dir: String,
        h: Arc<Hub>,
        zaphod: Arc<Agent>,
    }

    fn drive_session(title: &str) -> DriveFixture {
        let repo = init_repo();
        let state_dir = tempfile::tempdir().unwrap();
        let dir = repo.path().to_string_lossy().into_owned();
        std::fs::create_dir_all(repo.path().join("src/drive")).unwrap();
        std::fs::write(repo.path().join(DRIVE_PATH), DRIVE_BEFORE).unwrap();
        let state_path = state_dir.path().join("state.json");
        let h = Hub::new(Default::default(), state_path.to_str().unwrap());
        let zaphod = wall_session(&h, crate::types::Meta { title: title.into(), cwd: dir.clone(), repo: dir.clone(), ..Default::default() });
        let id = zaphod.meta().id;
        let cp = must_checkpoint(&dir, &id);
        zaphod.mu.lock().meta.checkpoints = vec![cp];
        std::fs::write(repo.path().join(DRIVE_PATH), drive_after()).unwrap();
        DriveFixture { _repo: repo, _state_dir: state_dir, dir, h, zaphod }
    }

    fn map_args(v: Value) -> serde_json::Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    fn only_note(a: &Arc<Agent>) -> Note {
        let notes = a.snapshot().meta.notes;
        assert_eq!(notes.len(), 1, "want one note, have {notes:?}");
        notes[0].clone()
    }

    #[test]
    fn notes_are_saved_with_the_session_and_come_back_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let path_s = path.to_str().unwrap();
        let h = Hub::new(Default::default(), path_s);
        let zaphod = wall_session(&h, crate::types::Meta { title: "Zaphod".into(), cwd: dir.path().to_string_lossy().into_owned(), ..Default::default() });
        zaphod.mu.lock().meta.notes = vec![Note {
            id: "n1".into(),
            path: DRIVE_PATH.into(),
            side: "new".into(),
            start: 10,
            lines: vec!["\treturn time.Duration(cfg.JumpMinutes) * time.Minute".into()],
            text: "The config is in minutes, not seconds.".into(),
            ..Default::default()
        }];
        h.save();
        let again = Hub::new(Default::default(), path_s);
        let got = again.agents();
        assert_eq!(got.len(), 1);
        let n = &got[0].meta().notes[0];
        assert_eq!(n.text, "The config is in minutes, not seconds.");
        assert_eq!((n.start, n.side.as_str(), n.lines.len()), (10, "new", 1));
    }

    #[test]
    fn an_agent_annotates_a_line_it_changed_and_the_note_is_saved() {
        let fx = drive_session("Zaphod");
        let out = fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 10.0, "end": 10.0, "note": MINUTES_WHY}))).unwrap();
        let n = only_note(&fx.zaphod);
        assert!(out.contains(&n.id), "reply {out:?}");
        assert_eq!((n.path.as_str(), n.side.as_str(), n.start, n.text.as_str()), (DRIVE_PATH, "new", 10, MINUTES_WHY));
        assert_eq!(n.lines, ["\treturn time.Duration(cfg.JumpMinutes) * time.Minute"]);
        assert!(std::fs::read_to_string(&fx.h.path).unwrap().contains("every caller passes minutes"));
    }

    #[test]
    fn the_annotate_tool_refuses_lines_the_session_did_not_change() {
        let fx = drive_session("Zaphod");
        assert!(fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 1.0, "end": 9.0, "note": MINUTES_WHY}))).unwrap_err().to_string().contains("changed"));
        assert!(fx.zaphod.annotate(&map_args(json!({"path": "magrathea/a.txt", "start": 1.0, "note": MINUTES_WHY}))).unwrap_err().to_string().contains("diff"));
        assert!(fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 10.0, "end": 99.0, "note": MINUTES_WHY}))).unwrap_err().to_string().contains("11 lines"));
        assert!(fx.zaphod.snapshot().meta.notes.is_empty());
    }

    #[test]
    fn a_range_that_touches_a_changed_line_is_accepted() {
        let fx = drive_session("Zaphod");
        fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 9.0, "end": 11.0, "note": MINUTES_WHY}))).unwrap();
        let n = only_note(&fx.zaphod);
        assert_eq!((n.start, n.lines.len(), n.lines[2].as_str()), (9, 3, "}"));
    }

    #[test]
    fn a_note_on_removed_lines_uses_the_old_side() {
        let fx = drive_session("Zaphod");
        fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "side": "old", "start": 10.0, "note": "Seconds made every jump 60 times too short."}))).unwrap();
        let n = only_note(&fx.zaphod);
        assert_eq!(n.side, "old");
        assert_eq!(n.lines[0], "\treturn time.Duration(cfg.JumpMinutes) * time.Second");
        assert!(fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "side": "old", "start": 9.0, "note": MINUTES_WHY}))).is_err());
        assert!(fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "side": "sideways", "start": 10.0, "note": MINUTES_WHY}))).unwrap_err().to_string().contains("side"));
    }

    #[test]
    fn the_annotate_tool_takes_absolute_and_folder_relative_paths() {
        let fx = drive_session("Zaphod");
        let abs = std::path::Path::new(&fx.dir).join(DRIVE_PATH).to_string_lossy().into_owned();
        fx.zaphod.annotate(&map_args(json!({"path": abs, "start": 10.0, "note": MINUTES_WHY}))).unwrap();
        fx.zaphod.mu.lock().meta.cwd = std::path::Path::new(&fx.dir).join("src").to_string_lossy().into_owned();
        fx.zaphod.annotate(&map_args(json!({"path": "drive/improbability.go", "start": 10.0, "note": MINUTES_WHY}))).unwrap();
        for n in fx.zaphod.snapshot().meta.notes {
            assert_eq!(n.path, DRIVE_PATH);
        }
    }

    #[test]
    fn notes_over_four_hundred_characters_are_refused_in_annotate() {
        let fx = drive_session("Zaphod");
        let ok400 = "é".repeat(400);
        fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 10.0, "note": ok400}))).unwrap();
        assert!(fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 10.0, "note": "x".repeat(401)}))).unwrap_err().to_string().contains("400"));
        assert!(fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 10.0, "note": "   "}))).is_err());
        let id = only_note(&fx.zaphod).id;
        assert!(fx.zaphod.annotate(&map_args(json!({"action": "replace", "id": id, "note": "x".repeat(401)}))).is_err());
        assert_eq!(only_note(&fx.zaphod).text, ok400);
    }

    #[test]
    fn replace_delete_and_list_work_on_the_sessions_own_notes() {
        let fx = drive_session("Zaphod");
        fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 10.0, "note": "Babel fish."}))).unwrap();
        let id = only_note(&fx.zaphod).id;

        fx.zaphod.annotate(&map_args(json!({"action": "replace", "id": id, "note": MINUTES_WHY}))).unwrap();
        let n = only_note(&fx.zaphod);
        assert_eq!((n.id.as_str(), n.text.as_str(), n.start), (id.as_str(), MINUTES_WHY, 10));

        fx.zaphod.annotate(&map_args(json!({"action": "replace", "id": id, "path": DRIVE_PATH, "start": 9.0, "end": 10.0, "note": MINUTES_WHY}))).unwrap();
        let n = only_note(&fx.zaphod);
        assert_eq!((n.id.as_str(), n.start, n.lines.len()), (id.as_str(), 9, 2));

        let out = fx.zaphod.annotate(&map_args(json!({"action": "list"}))).unwrap();
        assert!(out.contains(&id) && out.contains(MINUTES_WHY) && out.contains(&format!("{DRIVE_PATH}:9-10")));

        fx.zaphod.annotate(&map_args(json!({"action": "delete", "id": id}))).unwrap();
        assert!(fx.zaphod.snapshot().meta.notes.is_empty());
        assert!(!fx.zaphod.annotate(&map_args(json!({"action": "list"}))).unwrap().contains(&id));
        assert!(fx.zaphod.annotate(&map_args(json!({"action": "fold"}))).is_err());
    }

    #[test]
    fn a_session_cannot_change_another_sessions_notes() {
        let fx = drive_session("Zaphod");
        std::fs::write(std::path::Path::new(&fx.dir).join(DRIVE_PATH), DRIVE_BEFORE).unwrap();
        let trillian = wall_session(&fx.h, crate::types::Meta { title: "Trillian".into(), cwd: fx.dir.clone(), repo: fx.dir.clone(), ..Default::default() });
        let tid = trillian.meta().id;
        trillian.mu.lock().meta.checkpoints = vec![must_checkpoint(&fx.dir, &tid)];
        std::fs::write(std::path::Path::new(&fx.dir).join(DRIVE_PATH), drive_after()).unwrap();
        fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 10.0, "note": MINUTES_WHY}))).unwrap();
        let id = only_note(&fx.zaphod).id;

        assert!(trillian.annotate(&map_args(json!({"action": "replace", "id": id, "note": "Mostly harmless."}))).is_err());
        assert!(trillian.annotate(&map_args(json!({"action": "delete", "id": id}))).is_err());
        assert!(!trillian.annotate(&map_args(json!({"action": "list"}))).unwrap().contains(&id));
        assert_eq!(only_note(&fx.zaphod).text, MINUTES_WHY);
        assert!(trillian.snapshot().meta.notes.is_empty());
    }

    #[test]
    fn a_folder_outside_git_or_without_a_checkpoint_cannot_be_annotated() {
        let h = Hub::new(Default::default(), "");
        let tmp = tempfile::tempdir().unwrap();
        let marvin = wall_session(&h, crate::types::Meta { title: "Marvin".into(), cwd: tmp.path().to_string_lossy().into_owned(), ..Default::default() });
        assert!(marvin.annotate(&map_args(json!({"path": "brain.txt", "start": 1.0, "note": "Life."}))).unwrap_err().to_string().contains("git"));

        let repo = init_repo();
        let rdir = repo.path().to_string_lossy().into_owned();
        let arthur = wall_session(&h, crate::types::Meta { title: "Arthur".into(), cwd: rdir.clone(), repo: rdir, ..Default::default() });
        std::fs::write(repo.path().join("magrathea/a.txt"), "two").unwrap();
        assert!(arthur.annotate(&map_args(json!({"path": "magrathea/a.txt", "start": 1.0, "note": "Tea."}))).unwrap_err().to_string().contains("checkpoint"));
    }

    #[test]
    fn a_note_follows_its_lines_when_lines_above_are_added_in_git() {
        let fx = drive_session("Zaphod");
        fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 9.0, "end": 10.0, "note": MINUTES_WHY}))).unwrap();
        let shifted = drive_after().replacen(
            "import \"time\"\n",
            "import \"time\"\n\n// Towel is the most useful thing.\nvar Towel = 42\n",
            1,
        );
        std::fs::write(std::path::Path::new(&fx.dir).join(DRIVE_PATH), shifted).unwrap();
        let c = fx.h.compute_for(&fx.zaphod);
        assert_eq!(c.notes.len(), 1);
        assert_eq!((c.notes[0].at, c.notes[0].last), (12, 13));
        assert_eq!(only_note(&fx.zaphod).start, 12);
    }

    #[test]
    fn a_note_disappears_when_the_code_under_it_changes_again() {
        let fx = drive_session("Zaphod");
        fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 10.0, "note": MINUTES_WHY}))).unwrap();
        std::fs::write(std::path::Path::new(&fx.dir).join(DRIVE_PATH), DRIVE_BEFORE.replacen("time.Second", "time.Hour", 1)).unwrap();
        let c = fx.h.compute_for(&fx.zaphod);
        assert!(c.notes.is_empty() && c.files.len() == 1);
        assert!(fx.zaphod.snapshot().meta.notes.is_empty());
        assert!(!std::fs::read_to_string(&fx.h.path).unwrap().contains("every caller passes minutes"));
    }

    #[test]
    fn notes_disappear_when_their_lines_leave_the_diff() {
        let fx = drive_session("Zaphod");
        fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 10.0, "note": MINUTES_WHY}))).unwrap();
        fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "side": "old", "start": 10.0, "note": "Seconds were 60 times too short."}))).unwrap();
        assert_eq!(fx.h.compute_for(&fx.zaphod).notes.len(), 2);
        std::fs::write(std::path::Path::new(&fx.dir).join(DRIVE_PATH), DRIVE_BEFORE).unwrap();
        assert!(fx.h.compute_for(&fx.zaphod).notes.is_empty());
        assert!(fx.zaphod.snapshot().meta.notes.is_empty());
    }

    #[test]
    fn notes_go_when_the_sessions_checkpoint_is_gone() {
        let fx = drive_session("Zaphod");
        fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 10.0, "note": MINUTES_WHY}))).unwrap();
        fx.zaphod.mu.lock().meta.checkpoints = vec!["4242424242424242424242424242424242424242".into()];
        assert!(fx.h.compute_for(&fx.zaphod).notes.is_empty());
        assert!(fx.zaphod.snapshot().meta.notes.is_empty());
    }

    #[test]
    fn a_diff_that_cannot_be_read_keeps_the_notes() {
        let fx = drive_session("Zaphod");
        fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 10.0, "note": MINUTES_WHY}))).unwrap();
        let notes = fx.zaphod.snapshot().meta.notes;
        for c in [
            Changes { err: "git diff took longer than a minute".into(), ..Default::default() },
            Changes { no_git: true, ..Default::default() },
        ] {
            let got = fx.h.settle_notes(&fx.zaphod, &notes, c);
            assert!(got.notes.is_empty());
            only_note(&fx.zaphod);
        }
    }

    #[test]
    fn a_note_written_while_the_diff_was_being_read_is_kept() {
        let fx = drive_session("Zaphod");
        let cps = fx.zaphod.snapshot().meta.checkpoints;
        std::fs::write(std::path::Path::new(&fx.dir).join(DRIVE_PATH), DRIVE_BEFORE).unwrap();
        let stale = compute_changes(Some(&fx.h), "", &fx.dir, &cps, sb_repo::diff::DiffLimits::default());
        std::fs::write(std::path::Path::new(&fx.dir).join(DRIVE_PATH), drive_after()).unwrap();
        fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 10.0, "note": MINUTES_WHY}))).unwrap();

        fx.h.settle_notes(&fx.zaphod, &[], stale.clone());
        only_note(&fx.zaphod);
        let before = fx.zaphod.snapshot().meta.notes;
        fx.zaphod.annotate(&map_args(json!({"action": "replace", "id": before[0].id, "note": "Deep Thought says minutes."}))).unwrap();
        fx.h.settle_notes(&fx.zaphod, &before, stale);
        assert_eq!(only_note(&fx.zaphod).text, "Deep Thought says minutes.");
    }

    #[test]
    fn a_deleted_note_leaves_the_cached_changes_at_once() {
        let fx = drive_session("Zaphod");
        fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 10.0, "note": MINUTES_WHY}))).unwrap();
        let c = fx.h.compute_for(&fx.zaphod);
        fx.h.store_changes(&fx.zaphod, c);
        assert_eq!(fx.h.changes_of(&fx.zaphod).unwrap().notes.len(), 1);
        fx.zaphod.mu.lock().meta.notes.clear();
        assert_eq!(fx.h.changes_of(&fx.zaphod).unwrap().notes.len(), 0);
        fx.h.forget_changes(&fx.zaphod);
    }

    #[test]
    fn dismissing_a_note_removes_it_for_good_and_hiding_saves() {
        let fx = drive_session("Zaphod");
        fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 10.0, "note": MINUTES_WHY}))).unwrap();
        let id = only_note(&fx.zaphod).id;
        fx.zaphod.set_notes_hidden(true);
        assert!(std::fs::read_to_string(&fx.h.path).unwrap().contains("\"notesHidden\": true"));
        assert_eq!(fx.zaphod.snapshot().meta.notes.len(), 1);

        fx.zaphod.dismiss_note(&id);
        assert!(fx.zaphod.snapshot().meta.notes.is_empty());
        assert_eq!(fx.zaphod.snapshot().meta.dismissed.len(), 1);
        assert!(fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 10.0, "note": "again"}))).unwrap_err().to_string().contains("dismissed"));
        let again = Hub::new(Default::default(), &fx.h.path).agent_by_id(&fx.zaphod.meta().id).unwrap();
        assert!(again.meta().notes.is_empty() && again.meta().dismissed.len() == 1);
        assert!(fx.h.compute_for(&fx.zaphod).notes.is_empty());
    }

    #[test]
    fn inline_diffs_show_notes_whose_lines_still_match() {
        let fx = drive_session("Zaphod");
        fx.zaphod.annotate(&map_args(json!({"path": DRIVE_PATH, "start": 10.0, "note": MINUTES_WHY}))).unwrap();
        let c = fx.h.compute_for(&fx.zaphod);
        let abs = std::path::Path::new(&fx.dir).join(DRIVE_PATH).to_string_lossy().into_owned();
        let drive: Vec<FileDiff> = sb_repo::diff::claude_edit_diff(
            "Edit",
            &json!({
                "file_path": abs,
                "old_string": "func Jump(cfg Config) time.Duration {\n\treturn time.Duration(cfg.JumpMinutes) * time.Second\n}",
                "new_string": "func Jump(cfg Config) time.Duration {\n\treturn time.Duration(cfg.JumpMinutes) * time.Minute\n}"
            }),
        )
        .into_iter()
        .map(from_repo_file_diff)
        .collect();
        let (lines, spots, _) = inline_spots(&drive, &c.notes);
        assert_eq!(spots.len(), 1);
        assert_eq!(lines[spots[0].after].text, "\treturn time.Duration(cfg.JumpMinutes) * time.Minute");
        assert_eq!(lines[spots[0].after].kind, b'+');

        let patch: Vec<FileDiff> = sb_repo::diff::claude_patch_diff(&json!({
            "filePath": abs,
            "structuredPatch": [{
                "oldStart": 9.0, "oldLines": 4.0, "newStart": 9.0, "newLines": 4.0,
                "lines": [
                    " func Jump(cfg Config) time.Duration {",
                    "-  return time.Duration(cfg.JumpMinutes) * time.Second",
                    "+  return time.Duration(cfg.JumpMinutes) * time.Minute",
                    " }"
                ]
            }]
        }))
        .into_iter()
        .map(from_repo_file_diff)
        .collect();
        assert_eq!(inline_spots(&patch, &c.notes).1.len(), 1, "tabs turned to spaces must still match");

        let fish = vec![FileDiff {
            path: std::path::Path::new(&fx.dir).join("src/babel/fish.go").to_string_lossy().into_owned(),
            lines: vec![DiffLine { kind: b'+', text: "\treturn time.Duration(cfg.JumpMinutes) * time.Minute".into(), ..Default::default() }],
            ..Default::default()
        }];
        assert!(inline_spots(&fish, &c.notes).1.is_empty());

        let ctx_only = vec![FileDiff {
            path: abs,
            lines: vec![DiffLine { kind: b' ', text: "\treturn time.Duration(cfg.JumpMinutes) * time.Minute".into(), ..Default::default() }],
            ..Default::default()
        }];
        assert!(inline_spots(&ctx_only, &c.notes).1.is_empty());

        std::fs::write(std::path::Path::new(&fx.dir).join(DRIVE_PATH), DRIVE_BEFORE.replacen("time.Second", "time.Hour", 1)).unwrap();
        let c2 = fx.h.compute_for(&fx.zaphod);
        assert!(inline_spots(&drive, &c2.notes).1.is_empty());
    }
}
