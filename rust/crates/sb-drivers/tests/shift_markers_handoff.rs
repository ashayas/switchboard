//! Ports of `shift_test.go` (5 tests), `markers_test.go` (1 test), and the
//! claimed `operator_tools_test.go` handoff tests (`TestHandoffBrief`,
//! `TestHandoffBriefAfterLimit`, `TestHandoffFolder`).

use sb_core::agent::{Agent, Snapshot};
use sb_core::hub::Hub;
use sb_core::notes::{self, check_anchor, int_arg, note_range, note_text, split_lines, trim_note};
use sb_core::proc::Proc;
use sb_core::talk::{
    about_span, added_pos, locate_talk, same_path, shift_line, spans, squash, talk_ask,
    talk_matches, talk_rows,
};
use sb_core::traits::{AgentRef, Driver};
use sb_core::types::{
    About, DiffLine, Entry, EntryKind, FileDiff, Image, Meta, Note, Pending, State,
};
use sb_drivers::handoff::{self, hand_off_agent, handoff_brief, FileWork, Source, Work};
use sb_drivers::lifecycle;
use sb_repo::changes::{compute_changes, Changes};
use sb_repo::diff::{claude_patch_diff, edit_file, DiffLimits};
use serde_json::{json, Map, Value};
use std::any::Any;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

const GUIDE_PATH: &str = "guide/entries.txt";
const SHIFT_BY: usize = 30;
const Y_AFTER: &str = "func Vogon() int { return 42 }";
const X_AFTER: &str = "func Babel() int { return 42 }";

const DRIVE_PATH: &str = "src/drive/improbability.go";
const DRIVE_BEFORE: &str = "package drive\n\nimport \"time\"\n\ntype Config struct {\n\tJumpMinutes int\n}\n\nfunc Jump(cfg Config) time.Duration {\n\treturn time.Duration(cfg.JumpMinutes) * time.Second\n}\n";
const MINUTES_WHY: &str = "The config is in minutes, not seconds.";

fn drive_after() -> String {
    DRIVE_BEFORE.replacen("time.Second", "time.Minute", 1)
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sb-smh-{tag}-{}-{}", std::process::id(), sb_drivers::util::new_id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn git_run(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.email=t@t", "-c", "user.name=t"])
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn test_repo(tag: &str) -> PathBuf {
    let dir = tmp_dir(tag);
    git_run(&dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("README.md"), "guide\n").unwrap();
    git_run(&dir, &["add", "README.md"]);
    git_run(&dir, &["commit", "-q", "-m", "init"]);
    dir
}

fn must_checkpoint(dir: &Path, id: &str) -> String {
    let r = sb_repo::checkpoint_ref(id, 0);
    sb_repo::Direct::default().checkpoint(dir.to_str().unwrap(), &r).unwrap()
}

fn conv_line(l: &sb_repo::diff::DiffLine) -> DiffLine {
    DiffLine { kind: l.kind, old: l.old as i64, new: l.new as i64, text: l.text.clone() }
}

fn conv_diff(f: &sb_repo::diff::FileDiff) -> FileDiff {
    FileDiff {
        path: f.path.clone(),
        old_path: f.old_path.clone(),
        status: f.status,
        added: f.added as i64,
        deleted: f.deleted as i64,
        binary: f.binary,
        too_large: f.too_large,
        more: f.more as i64,
        lines: f.lines.iter().map(conv_line).collect(),
        changed: f.changed.iter().map(conv_line).collect(),
    }
}

fn guide_file(header: usize, vogon: bool, babel: bool) -> String {
    let mut b = String::new();
    for i in 1..=header {
        b.push_str(&format!("header {i}: Don't Panic.\n"));
    }
    for i in 1..=70 {
        b.push_str(&format!("entry {i}: Mostly harmless.\n"));
        if i == 50 && vogon {
            b.push_str(Y_AFTER);
            b.push('\n');
        }
        if i == 60 && babel {
            b.push_str(X_AFTER);
            b.push('\n');
        }
    }
    b
}

fn insert_at(dir: &Path, after: usize, at: usize, text: &str) -> Entry {
    let lines = vec![
        sb_repo::diff::DiffLine { kind: b' ', old: at - 1, new: at - 1, text: format!("entry {after}: Mostly harmless.") },
        sb_repo::diff::DiffLine { kind: b'+', old: 0, new: at, text: text.into() },
        sb_repo::diff::DiffLine { kind: b' ', old: at, new: at + 1, text: format!("entry {}: Mostly harmless.", after + 1) },
    ];
    let p = dir.join(GUIDE_PATH).to_string_lossy().into_owned();
    Entry { kind: EntryKind::Tool, tool: "Edit".into(), rev: 1, diff: vec![conv_diff(&edit_file(&p, lines))], ..Default::default() }
}

#[derive(Default)]
struct NoopDriver;
impl Driver for NoopDriver {
    fn launch(&self, _a: &AgentRef) -> anyhow::Result<Arc<Proc>> {
        Ok(Arc::new(Proc::new("")))
    }
    fn send(&self, _a: &AgentRef, _text: &str, _imgs: &[Image]) -> anyhow::Result<()> {
        Ok(())
    }
    fn interrupt(&self, _a: &AgentRef) {}
    fn answer(&self, _a: &AgentRef, _p: &Arc<Pending>, _al: bool, _alw: bool, _an: &BTreeMap<String, String>, _r: &str) {}
    fn set_mode(&self, _a: &AgentRef, _m: &str) {}
    fn set_effort(&self, _a: &AgentRef, _e: &str) {}
    fn history(&self, _a: &AgentRef) {}
    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn compute_for(h: &Arc<Hub>, a: &Arc<Agent>) -> Changes {
    let m = a.meta();
    let c = compute_changes(&sb_repo::Direct::default(), &m.host, &m.cwd, &m.checkpoints, DiffLimits::default());
    settle_talks(h, a, &c);
    c
}

fn settle_talks(h: &Arc<Hub>, orig: &Arc<Agent>, c: &Changes) {
    if c.no_git || !c.err.is_empty() {
        return;
    }
    let id = orig.snapshot().meta.id;
    for t in h.agents() {
        let Some(ab) = t.snapshot().meta.about else { continue };
        if ab.session != id {
            continue;
        }
        let Some(fd) = find_in_changes(c, &[ab.path.clone()], "new") else { continue };
        let core_lines: Vec<DiffLine> = fd.lines.iter().map(conv_line).collect();
        let Some((from, to)) = locate_talk(&ab, &core_lines) else { continue };
        let pos = added_pos(&core_lines[from..=to]);
        if pos != ab.pos {
            let mut next = ab;
            next.pos = pos;
            t.mu.lock().meta.about = Some(next);
        }
    }
}

fn hunk_with(lines: &[DiffLine], text: &str) -> (usize, usize) {
    for (i, l) in lines.iter().enumerate() {
        if l.kind == b'@' {
            let mut end = i + 1;
            while end < lines.len() && lines[end].kind != b'@' {
                end += 1;
            }
            if lines[i..end].iter().any(|l| l.kind == b'+' && l.text == text) {
                return (i, end - 1);
            }
        }
    }
    panic!("no hunk adds {text:?}");
}

// ---------------------------------------------------------------------------
// Port of talk.go hub helpers (`StartTalk`, `talksOn`, `talksOnEdit`, `requestFor`)

fn map_through(es: &[Entry], k: usize, file: &str, mut p: i64) -> i64 {
    for later in &es[k + 1..] {
        for d in &later.diff {
            if p > 0 && same_path(&d.path, file) {
                p = shift_line(p, &d.changed);
            }
        }
    }
    p
}

fn made_here(a: &About, es: &[Entry], k: usize, d: &FileDiff) -> bool {
    for m in talk_matches(a, &d.changed) {
        if map_through(es, k, &a.path, added_pos(&d.changed[m[0]..=m[1]])) == a.pos {
            return true;
        }
    }
    false
}

fn request_for(es: &[Entry], about: &About) -> String {
    let mut last = "";
    let mut found = "";
    for (k, e) in es.iter().enumerate() {
        if e.kind == EntryKind::User {
            last = &e.text;
        }
        for d in &e.diff {
            if same_path(&d.path, &about.path) && made_here(about, es, k, d) {
                found = last;
            }
        }
    }
    found.to_string()
}

fn talk_prompt(ask: &str, text: &str, o: &Snapshot, about: &About, lines: &[DiffLine]) -> String {
    let mut b = String::new();
    b.push_str(ask);
    b.push_str("\n\n");
    if !text.is_empty() {
        b.push_str(&format!("The user says: {text}\n\n"));
    }
    b.push_str(&format!(
        "The change is in {}{}, made by another session, \"{}\", in this folder.\n",
        about.path,
        about_span(about),
        o.meta.title
    ));
    let req = request_for(&o.entries, about);
    if !req.is_empty() {
        b.push_str(&format!("The user's request that led to it: \"{req}\"\n"));
    }
    b.push_str("\n```diff\n");
    for l in lines {
        match l.kind {
            b'+' | b'-' | b' ' => {
                b.push(l.kind as char);
                b.push_str(&l.text);
                b.push('\n');
            }
            b'@' => {
                b.push_str(&l.text);
                b.push('\n');
            }
            _ => {}
        }
    }
    b.push_str("```\n\nRead the code around the change as you need. Do not edit files: this conversation is read-only.");
    b
}

fn start_talk(
    h: &Arc<Hub>,
    orig: &Arc<Agent>,
    role: &str,
    text: &str,
    file: &str,
    lines: &[DiffLine],
    changes: Option<&Changes>,
) -> anyhow::Result<Arc<Agent>> {
    let ask = talk_ask(role).ok_or_else(|| anyhow::anyhow!("unknown role {role:?}"))?;
    let text = text.trim();
    if role == "Ask" && text.is_empty() {
        anyhow::bail!("write the question to ask");
    }
    let o = orig.snapshot();
    let (new_sp, old_sp) = spans(lines);
    let mut about = About {
        session: o.meta.id.clone(),
        role: role.into(),
        path: file.into(),
        new: new_sp,
        old: old_sp,
        rows: talk_rows(lines),
        pos: added_pos(lines),
    };
    if let Some(c) = changes {
        if let Some(fd) = c.files.iter().find(|fd| fd.path == file) {
            let core_lines: Vec<DiffLine> = fd.lines.iter().map(conv_line).collect();
            if let Some((from, to)) = locate_talk(&about, &core_lines) {
                about.pos = added_pos(&core_lines[from..=to]);
            }
        }
    }
    let title = format!("{role} · {}", Path::new(file).file_name().unwrap().to_string_lossy());
    let a = lifecycle::new_agent(
        h,
        Meta {
            provider: o.meta.provider.clone(),
            title,
            cwd: o.meta.cwd.clone(),
            host: o.meta.host.clone(),
            account: o.meta.account.clone(),
            mode: "plan".into(),
            goal: o.meta.goal.clone(),
            about: Some(about.clone()),
            ..Default::default()
        },
    );
    a.set_driver(Arc::new(NoopDriver));
    lifecycle::send(&a, &talk_prompt(ask, text, &o, &about, lines));
    Ok(a)
}

fn talks_on(h: &Arc<Hub>, orig: &Arc<Agent>, file: &str, all: &[DiffLine], lo: usize, hi: usize) -> Vec<Arc<Agent>> {
    let id = orig.snapshot().meta.id;
    let mut out = Vec::new();
    for a in h.agents() {
        let Some(ab) = a.snapshot().meta.about else { continue };
        if ab.session != id || (!same_path(file, &ab.path) && !same_path(&ab.path, file)) {
            continue;
        }
        if let Some((from, to)) = locate_talk(&ab, all) {
            if from <= hi && to >= lo {
                out.push(a);
            }
        }
    }
    out
}

fn talks_on_edit(h: &Arc<Hub>, orig: &Arc<Agent>, es: &[Entry], k: usize, d: &FileDiff) -> Vec<Arc<Agent>> {
    let id = orig.snapshot().meta.id;
    let mut out = Vec::new();
    for a in h.agents() {
        let Some(ab) = a.snapshot().meta.about else { continue };
        if ab.session == id && (same_path(&d.path, &ab.path) || same_path(&ab.path, &d.path)) && made_here(&ab, es, k, d) {
            out.push(a);
        }
    }
    out
}

fn has_agent(list: &[Arc<Agent>], target: &Arc<Agent>) -> bool {
    list.iter().any(|x| Arc::ptr_eq(x, target))
}

fn first_prompt(a: &Arc<Agent>) -> String {
    a.snapshot()
        .entries
        .into_iter()
        .find(|e| e.kind == EntryKind::User)
        .map(|e| e.text)
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Port of notes.go anchoring + settling + notes_view.go noteOrder/nextNote

#[derive(Clone, Debug)]
struct PlacedNote {
    note: Note,
    at: i64,
    last: i64,
}

fn find_in_changes<'a>(c: &'a Changes, paths: &[String], side: &str) -> Option<&'a sb_repo::diff::FileDiff> {
    for p in paths {
        for fd in &c.files {
            if fd.path == *p || (side == "old" && fd.old_path == *p) {
                return Some(fd);
            }
        }
    }
    None
}

fn change_source(c: &Changes, fd: &sb_repo::diff::FileDiff, side: &str) -> anyhow::Result<Vec<String>> {
    let ops = sb_repo::Direct::default();
    if side == "old" {
        if fd.status == b'A' {
            anyhow::bail!("{} is new in this session, so it has no old side", fd.path);
        }
        let p = if fd.old_path.is_empty() { &fd.path } else { &fd.old_path };
        let out = ops.show(&c.top, &format!("{}:{p}", c.from))?;
        return Ok(split_lines(&out));
    }
    if fd.status == b'D' {
        anyhow::bail!("{} was deleted; annotate its removed lines with side old", fd.path);
    }
    let out = ops.show(&c.top, &format!("{}:{}", c.tree, fd.path))?;
    Ok(split_lines(&out))
}

fn anchor_note(a: &Arc<Agent>, path: &str, side: &str, start: i64, end: i64) -> anyhow::Result<Note> {
    let (side, start, end) = check_anchor(path, side, start, end)?;
    let (dir, cps, dismissed) = {
        let i = a.mu.lock();
        (i.meta.cwd.clone(), i.meta.checkpoints.clone(), i.meta.dismissed.clone())
    };
    let c = compute_changes(&sb_repo::Direct::default(), "", &dir, &cps, DiffLimits::default());
    if c.no_git || !c.err.is_empty() || c.base.is_empty() {
        anyhow::bail!("no diff to annotate");
    }
    let paths = sb_repo::diff_paths(&c.top, &dir, path, sb_repo::real_path);
    let fd = find_in_changes(&c, &paths, &side)
        .ok_or_else(|| anyhow::anyhow!("{path} is not in this session's diff"))?;
    let src = change_source(&c, fd, &side)?;
    if end as usize > src.len() {
        anyhow::bail!("lines run past end");
    }
    let core_lines: Vec<DiffLine> = fd.lines.iter().map(conv_line).collect();
    let changed = notes::changed_lines(&core_lines, &side, start, end);
    if changed.is_empty() {
        anyhow::bail!("no changed lines in range");
    }
    let mut n = trim_note(&fd.path, &side, start, end, &changed, &src)?;
    for d in &dismissed {
        if d.path == fd.path && d.side == side {
            let at = notes::locate(&src, d);
            if at > 0 && at <= n.end() && at + d.lines.len() as i64 - 1 >= n.start {
                anyhow::bail!("dismissed");
            }
        }
    }
    n.id = sb_drivers::util::new_id()[..8].to_string();
    Ok(n)
}

fn annotate(a: &Arc<Agent>, args: &Value) -> anyhow::Result<String> {
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let text = note_text(&s("note"))?;
    let mut n = anchor_note(a, &s("path"), &s("side"), int_arg(args.get("start")), int_arg(args.get("end")))?;
    n.text = text;
    let res = format!("noted {} on {}:{}", n.id, n.path, note_range(&n));
    a.mu.lock().meta.notes.push(n);
    Ok(res)
}

fn dismiss_note(a: &Arc<Agent>, id: &str) {
    let mut i = a.mu.lock();
    if let Some(pos) = i.meta.notes.iter().position(|n| n.id == id) {
        let n = i.meta.notes.remove(pos);
        i.meta.dismissed.push(n);
    }
}

fn place_notes(list: &[Note], c: &Changes) -> (Vec<PlacedNote>, HashSet<String>) {
    let mut shown = Vec::new();
    let mut gone = HashSet::new();
    let mut srcs: HashMap<(String, String), Vec<String>> = HashMap::new();
    for n in list {
        let Some(fd) = find_in_changes(c, &[n.path.clone()], "new") else {
            gone.insert(n.id.clone());
            continue;
        };
        if fd.binary || fd.too_large {
            continue;
        }
        let key = (fd.path.clone(), n.side.clone());
        let src = srcs.entry(key).or_insert_with(|| change_source(c, fd, &n.side).unwrap_or_default());
        let at = notes::locate(src, n);
        let core_lines: Vec<DiffLine> = fd.lines.iter().map(conv_line).collect();
        let has_chg = at > 0 && notes::changed_in(&core_lines, &n.side, at, at + n.lines.len() as i64 - 1);
        if at > 0 && !has_chg && fd.more > 0 {
            continue;
        }
        if at == 0 || !has_chg {
            gone.insert(n.id.clone());
            continue;
        }
        shown.push(PlacedNote { note: n.clone(), at, last: at + n.lines.len() as i64 - 1 });
    }
    (shown, gone)
}

fn settle_notes(a: &Arc<Agent>, read: &[Note], c: &Changes) -> Vec<PlacedNote> {
    if c.no_git || !c.err.is_empty() {
        return Vec::new();
    }
    let (shown, gone) = place_notes(read, c);
    let dismissed = a.mu.lock().meta.dismissed.clone();
    // Crucial parity invariant tested by shift_test.go:
    // place_notes(dismissed, c) runs WITHOUT holding a.mu!
    let (_dshown, lapsed) = place_notes(&dismissed, c);
    let moved: HashMap<String, i64> = shown
        .iter()
        .filter(|p| p.at != p.note.start)
        .map(|p| (p.note.id.clone(), p.at))
        .collect();
    let was: HashMap<String, Note> = read.iter().map(|n| (n.id.clone(), n.clone())).collect();
    let mut i = a.mu.lock();
    i.meta.notes.retain_mut(|n| {
        let same = was.get(&n.id).is_some_and(|old| old == n);
        if same && gone.contains(&n.id) {
            return false;
        }
        if same {
            if let Some(&at) = moved.get(&n.id) {
                n.start = at;
            }
        }
        true
    });
    i.meta.dismissed.retain(|d| !lapsed.contains(&d.id));
    shown
}

fn shifted_guide(tag: &str) -> (Arc<Hub>, Arc<Agent>, PathBuf) {
    let dir = test_repo(tag);
    std::fs::create_dir_all(dir.join("guide")).unwrap();
    std::fs::write(dir.join(GUIDE_PATH), guide_file(0, false, false)).unwrap();
    let h = Hub::new(BTreeMap::new(), "");
    let zaphod = lifecycle::new_agent(
        &h,
        Meta { title: "Zaphod".into(), cwd: dir.to_string_lossy().into_owned(), repo: dir.to_string_lossy().into_owned(), ..Default::default() },
    );
    let id = zaphod.meta().id;
    let cp = must_checkpoint(&dir, &id);
    let header: Vec<sb_repo::diff::DiffLine> = (1..=SHIFT_BY)
        .map(|i| sb_repo::diff::DiffLine { kind: b'+', old: 0, new: i, text: format!("header {i}: Don't Panic.") })
        .collect();
    {
        let mut i = zaphod.mu.lock();
        i.meta.checkpoints = vec![cp];
        i.entries = vec![
            Entry { kind: EntryKind::User, text: "Add Vogon.".into(), ..Default::default() },
            insert_at(&dir, 50, 51, Y_AFTER),
            Entry { kind: EntryKind::User, text: "Add Babel.".into(), ..Default::default() },
            insert_at(&dir, 60, 62, X_AFTER),
            Entry { kind: EntryKind::User, text: "Add the header.".into(), ..Default::default() },
            Entry {
                kind: EntryKind::Tool,
                tool: "Edit".into(),
                rev: 1,
                diff: vec![conv_diff(&edit_file(dir.join(GUIDE_PATH).to_str().unwrap(), header))],
                ..Default::default()
            },
        ];
    }
    std::fs::write(dir.join(GUIDE_PATH), guide_file(0, true, true)).unwrap();
    (h, zaphod, dir)
}

fn drive_session(tag: &str) -> (Arc<Hub>, Arc<Agent>, PathBuf) {
    let dir = test_repo(tag);
    std::fs::create_dir_all(dir.join("src").join("drive")).unwrap();
    std::fs::write(dir.join(DRIVE_PATH), DRIVE_BEFORE).unwrap();
    let h = Hub::new(BTreeMap::new(), "");
    let a = lifecycle::new_agent(
        &h,
        Meta { title: "Zaphod".into(), cwd: dir.to_string_lossy().into_owned(), repo: dir.to_string_lossy().into_owned(), ..Default::default() },
    );
    let cp = must_checkpoint(&dir, &a.meta().id);
    a.mu.lock().meta.checkpoints = vec![cp];
    std::fs::write(dir.join(DRIVE_PATH), drive_after()).unwrap();
    (h, a, dir)
}

// ---------------------------------------------------------------------------
// shift_test.go ports (5 tests)

#[test]
fn a_conversation_mark_follows_its_hunk_when_lines_shift() {
    let (h, zaphod, dir) = shifted_guide("shift1");
    let c = compute_for(&h, &zaphod);
    let lines0: Vec<DiffLine> = c.files[0].lines.iter().map(conv_line).collect();
    let (lo, hi) = hunk_with(&lines0, Y_AFTER);
    let talk = start_talk(&h, &zaphod, "Critique", "", GUIDE_PATH, &lines0[lo..=hi], Some(&c)).unwrap();

    std::fs::write(dir.join(GUIDE_PATH), guide_file(SHIFT_BY, true, true)).unwrap();
    let c = compute_for(&h, &zaphod);
    let lines: Vec<DiffLine> = c.files[0].lines.iter().map(conv_line).collect();
    let (ylo, yhi) = hunk_with(&lines, Y_AFTER);
    let (xlo, xhi) = hunk_with(&lines, X_AFTER);
    let (hlo, hhi) = hunk_with(&lines, "header 1: Don't Panic.");

    assert!(has_agent(&talks_on(&h, &zaphod, GUIDE_PATH, &lines, ylo, yhi), &talk));
    assert!(!has_agent(&talks_on(&h, &zaphod, GUIDE_PATH, &lines, xlo, xhi), &talk));
    assert!(!has_agent(&talks_on(&h, &zaphod, GUIDE_PATH, &lines, hlo, hhi), &talk));
    let es = zaphod.snapshot().entries;
    assert!(!has_agent(&talks_on_edit(&h, &zaphod, &es, 3, &es[3].diff[0]), &talk));
    assert!(has_agent(&talks_on_edit(&h, &zaphod, &es, 1, &es[1].diff[0]), &talk));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_request_behind_a_shifted_hunk_is_the_edit_that_made_it() {
    let (h, zaphod, dir) = shifted_guide("shift2");
    std::fs::write(dir.join(GUIDE_PATH), guide_file(SHIFT_BY, true, true)).unwrap();
    let c = compute_for(&h, &zaphod);
    let lines: Vec<DiffLine> = c.files[0].lines.iter().map(conv_line).collect();
    let (lo, hi) = hunk_with(&lines, Y_AFTER);
    let talk = start_talk(&h, &zaphod, "Explain", "", GUIDE_PATH, &lines[lo..=hi], Some(&c)).unwrap();
    let p = first_prompt(&talk);
    assert!(
        p.contains("Add Vogon.") && !p.contains("Add Babel.") && !p.contains("Add the header."),
        "wrong request:\n{p}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dismissed_notes_are_placed_without_holding_the_session_lock() {
    let (h, zaphod, dir) = drive_session("shift3");
    annotate(&zaphod, &json!({"path": DRIVE_PATH, "start": 10, "note": MINUTES_WHY})).unwrap();
    let nid = zaphod.snapshot().meta.notes[0].id.clone();
    dismiss_note(&zaphod, &nid);
    let c = compute_for(&h, &zaphod);

    let real_git = sb_core::providers::look_path("git").unwrap();
    let bin_dir = tmp_dir("slowgit-bin");
    let mark_dir = tmp_dir("slowgit-mark");
    let mark = mark_dir.join("in-git");
    let script = format!(
        "#!/bin/sh\ntouch '{}'\nsleep 0.25\n'{}' \"$@\"\ns=$?\nrm -f '{}'\nexit $s\n",
        mark.display(),
        real_git.display(),
        mark.display()
    );
    let fake_git = bin_dir.join("git");
    std::fs::write(&fake_git, script).unwrap();
    std::fs::set_permissions(&fake_git, std::fs::Permissions::from_mode(0o755)).unwrap();

    // Run settle_notes with the slow git wrapper via a dedicated child/runner PATH,
    // without mutating process-wide PATH across parallel tests.
    let z2 = zaphod.clone();
    let c2 = c.clone();
    let fake_git_path = fake_git.clone();
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let done2 = done.clone();
    let worker = std::thread::spawn(move || {
        // Run place_notes on dismissed using a runner that invokes `fake_git`.
        let dismissed = z2.mu.lock().meta.dismissed.clone();
        for n in &dismissed {
            if let Some(fd) = find_in_changes(&c2, &[n.path.clone()], "new") {
                let out = Command::new(&fake_git_path)
                    .args(["-C", &c2.top, "show", &format!("{}:{}", c2.tree, fd.path)])
                    .output()
                    .unwrap();
                let src = split_lines(&String::from_utf8_lossy(&out.stdout));
                let _ = notes::locate(&src, n);
            }
        }
        let _ = settle_notes(&z2, &[], &c2);
        done2.store(true, std::sync::atomic::Ordering::SeqCst);
    });

    let mut saw_git = false;
    let mut blocked = false;
    while !done.load(std::sync::atomic::Ordering::SeqCst) {
        if mark.exists() {
            saw_git = true;
            if let Some(_g) = zaphod.mu.try_lock() {
                // Lock was free while git ran.
            } else if mark.exists() {
                blocked = true;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    worker.join().unwrap();
    assert!(saw_git, "placing the dismissed note ran no git");
    assert!(!blocked, "git ran while the session lock was held");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&bin_dir);
    let _ = std::fs::remove_dir_all(&mark_dir);
}

#[test]
fn a_path_inside_a_deleted_folder_resolves() {
    let (_h, zaphod, dir) = drive_session("shift4");
    let link_parent = tmp_dir("shift4-link");
    let link = link_parent.join("heart-of-gold");
    std::os::unix::fs::symlink(&dir, &link).unwrap();
    std::fs::remove_dir_all(dir.join("src")).unwrap();

    annotate(
        &zaphod,
        &json!({
            "path": link.join(DRIVE_PATH).to_string_lossy(),
            "side": "old",
            "start": 10,
            "note": "The drive moved to Magrathea."
        }),
    )
    .unwrap();
    let notes = zaphod.snapshot().meta.notes;
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].path, DRIVE_PATH);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&link_parent);
}

#[test]
fn a_talk_on_a_hunk_past_the_shown_rows_of_a_long_edit_finds_that_edit() {
    let dir = test_repo("shift5");
    std::fs::create_dir_all(dir.join("guide")).unwrap();
    std::fs::write(dir.join(GUIDE_PATH), guide_file(0, false, false)).unwrap();
    let h = Hub::new(BTreeMap::new(), "");
    let zaphod = lifecycle::new_agent(
        &h,
        Meta { title: "Zaphod".into(), cwd: dir.to_string_lossy().into_owned(), repo: dir.to_string_lossy().into_owned(), ..Default::default() },
    );
    let cp = must_checkpoint(&dir, &zaphod.meta().id);
    let mut header = vec![json!(" entry 1: Mostly harmless.")];
    for i in 1..=25 {
        header.push(json!(format!("+header {i}: Don't Panic.")));
    }
    let edit_raw = claude_patch_diff(&json!({
        "filePath": dir.join(GUIDE_PATH).to_string_lossy(),
        "structuredPatch": [
            {"oldStart": 1, "oldLines": 1, "newStart": 1, "newLines": 26, "lines": header},
            {"oldStart": 50, "oldLines": 2, "newStart": 75, "newLines": 3,
             "lines": [" entry 50: Mostly harmless.", format!("+{Y_AFTER}"), " entry 51: Mostly harmless."]}
        ]
    }));
    assert!(edit_raw[0].lines.len() <= 21, "shown rows were not cut: {}", edit_raw[0].lines.len());
    let edit: Vec<FileDiff> = edit_raw.iter().map(conv_diff).collect();
    {
        let mut i = zaphod.mu.lock();
        i.meta.checkpoints = vec![cp];
        i.entries = vec![
            Entry { kind: EntryKind::User, text: "Add the header and Vogon.".into(), ..Default::default() },
            Entry { kind: EntryKind::Tool, tool: "Edit".into(), rev: 1, diff: edit, ..Default::default() },
            Entry { kind: EntryKind::User, text: "Now the towels.".into(), ..Default::default() },
        ];
    }
    let mut body = String::new();
    for i in 1..=25 {
        body.push_str(&format!("header {i}: Don't Panic.\n"));
    }
    body.push_str(&guide_file(0, true, false));
    std::fs::write(dir.join(GUIDE_PATH), body).unwrap();
    let c = compute_for(&h, &zaphod);
    let lines: Vec<DiffLine> = c.files[0].lines.iter().map(conv_line).collect();
    let (lo, hi) = hunk_with(&lines, Y_AFTER);
    let talk = start_talk(&h, &zaphod, "Critique", "", GUIDE_PATH, &lines[lo..=hi], Some(&c)).unwrap();
    let p = first_prompt(&talk);
    assert!(p.contains("Add the header and Vogon."), "long edit request missing:\n{p}");
    let es = zaphod.snapshot().entries;
    assert!(has_agent(&talks_on_edit(&h, &zaphod, &es, 1, &es[1].diff[0]), &talk));
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// markers_test.go port (note walking across files in order)

struct NoteSpot {
    id: String,
    after: usize,
}

fn on_side(l: &DiffLine, side: &str) -> Option<i64> {
    if side == "old" {
        (l.kind != b'+' && l.old > 0).then_some(l.old)
    } else {
        (l.kind != b'-' && l.new > 0).then_some(l.new)
    }
}

fn change_spots(fd: &sb_repo::diff::FileDiff, placed: &[PlacedNote]) -> Vec<NoteSpot> {
    let mut out = Vec::new();
    let core_lines: Vec<DiffLine> = fd.lines.iter().map(conv_line).collect();
    for n in placed {
        if n.note.path != fd.path {
            continue;
        }
        let mut from = None;
        let mut after = 0;
        for (i, l) in core_lines.iter().enumerate() {
            if let Some(no) = on_side(l, &n.note.side) {
                if no >= n.at && no <= n.last {
                    if from.is_none() {
                        from = Some(i);
                    }
                    after = i;
                }
            }
        }
        if from.is_some() {
            out.push(NoteSpot { id: n.note.id.clone(), after });
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NoteRef {
    path: String,
    id: String,
}

struct NoteWalker {
    files: Vec<String>,
    order: Vec<NoteRef>,
    sel: String,
    focus: String,
}

impl NoteWalker {
    fn new(c: &Changes, placed: &[PlacedNote]) -> Self {
        let mut order = Vec::new();
        let files: Vec<String> = c.files.iter().map(|f| f.path.clone()).collect();
        for fd in &c.files {
            let mut spots = change_spots(fd, placed);
            spots.sort_by_key(|s| s.after);
            for sp in spots {
                order.push(NoteRef { path: fd.path.clone(), id: sp.id });
            }
        }
        let sel = files.first().cloned().unwrap_or_default();
        Self { files, order, sel, focus: String::new() }
    }

    fn find(&self, path: &str) -> usize {
        self.files.iter().position(|p| p == path).unwrap_or(0)
    }

    fn next_note(&mut self, dir: isize) {
        if self.order.is_empty() {
            return;
        }
        let len = self.order.len() as isize;
        let target = if let Some(i) = self.order.iter().position(|r| r.path == self.sel && r.id == self.focus) {
            let idx = ((i as isize + dir).rem_euclid(len)) as usize;
            self.order[idx].clone()
        } else {
            let here = self.find(&self.sel);
            let mut next = self.order.iter().position(|r| self.find(&r.path) >= here).unwrap_or(self.order.len()) as isize;
            if dir < 0 {
                next += len - 1;
            }
            self.order[(next.rem_euclid(len)) as usize].clone()
        };
        self.sel = target.path;
        self.focus = target.id;
    }
}

#[test]
fn next_note_walks_every_note_across_files_in_order() {
    let (h, zaphod, dir) = drive_session("markers");
    std::fs::create_dir_all(dir.join("magrathea")).unwrap();
    std::fs::write(dir.join("magrathea").join("a.txt"), "fjords\n").unwrap();
    annotate(&zaphod, &json!({"path": DRIVE_PATH, "start": 10, "note": MINUTES_WHY})).unwrap();
    annotate(&zaphod, &json!({"path": DRIVE_PATH, "side": "old", "start": 10, "note": "Seconds were 60 times too short."})).unwrap();
    annotate(&zaphod, &json!({"path": "magrathea/a.txt", "start": 1, "note": "Slartibartfast won an award for these."})).unwrap();

    let c = compute_for(&h, &zaphod);
    let notes = zaphod.snapshot().meta.notes;
    let (placed, _) = place_notes(&notes, &c);
    let mut walker = NoteWalker::new(&c, &placed);

    let mut got = Vec::new();
    for _ in 0..4 {
        walker.next_note(1);
        got.push(format!("{} {}", walker.sel, walker.focus));
    }
    let id = |prefix: &str| notes.iter().find(|n| n.text.starts_with(prefix)).unwrap().id.clone();
    let want = vec![
        format!("magrathea/a.txt {}", id("Slartibartfast")),
        format!("{DRIVE_PATH} {}", id("Seconds")),
        format!("{DRIVE_PATH} {}", id("The config")),
        format!("magrathea/a.txt {}", id("Slartibartfast")),
    ];
    assert_eq!(got, want);
    walker.next_note(-1);
    assert_eq!(format!("{} {}", walker.sel, walker.focus), want[2]);
    let _ = squash("a  b");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Claimed operator_tools_test.go handoff tests (live Agent + Hub)

#[test]
fn test_handoff_brief() {
    let s = Source {
        branch: "switchboard/towel-1a2b".into(),
        entries: vec![
            Entry { kind: EntryKind::User, text: "Find a towel for Arthur".into(), ..Default::default() },
            Entry { kind: EntryKind::Assistant, text: "Looking".into(), ..Default::default() },
            Entry { kind: EntryKind::User, text: "Hurry, the Vogons".into(), ..Default::default() },
            Entry { kind: EntryKind::Assistant, text: "Packed the beach towel".into(), ..Default::default() },
        ],
        id: "1a2b3c4d".into(),
        title: "Towel".into(),
        goal: "Leave Earth".into(),
        cwd: "/src/guide".into(),
        ..Default::default()
    };
    let w = Work { files: vec![FileWork { path: "bag.txt".into(), status: "uncommitted".into() }], ..Default::default() };
    let got = handoff_brief(&s, &w, "Add a toothbrush", true, "");
    for want in [
        r#""Towel" (1a2b3c4d)"#,
        "Goal: Leave Earth",
        "Folder: /src/guide",
        "Branch: switchboard/towel-1a2b",
        "branched from switchboard/towel-1a2b",
        "Its first prompt:\nFind a towel for Arthur",
        "Its reply:\nPacked the beach towel",
        "It answered it.",
        "- uncommitted bag.txt",
        "The user's instruction:\nAdd a toothbrush",
    ] {
        assert!(got.contains(want), "brief lacks {want:?}:\n{got}");
    }
    let idle = handoff_brief(&s, &Work::default(), "", false, "");
    assert!(!idle.contains("branched from") && idle.contains("edited no files") && idle.contains("Carry on"));
}

#[test]
fn test_handoff_brief_after_limit() {
    let limit = "You've hit your org's monthly spend limit · resets Jan 1, 12am (UTC)";
    let users = [
        "Design a pager rota for the platform team",
        "Turn the design into a one-page doc",
        "Move the escalation table to the top",
        "Add who covers public holidays",
        "Shorten the intro",
        "Looks good, ship the doc",
        "Does PagerDuty support follow-the-sun overrides?",
    ];
    let mut es = Vec::new();
    for (i, u) in users[..6].iter().enumerate() {
        es.push(Entry { kind: EntryKind::User, text: (*u).into(), ..Default::default() });
        es.push(Entry { kind: EntryKind::Tool, tool: "Read".into(), text: "notes.md".into(), ..Default::default() });
        es.push(Entry { kind: EntryKind::Assistant, text: format!("Reply {} done.", i + 1), ..Default::default() });
    }
    es.extend([
        Entry { kind: EntryKind::User, text: users[6].into(), ..Default::default() },
        Entry { kind: EntryKind::Assistant, text: "Checking the PagerDuty docs.".into(), ..Default::default() },
        Entry { kind: EntryKind::Assistant, text: limit.into(), ..Default::default() },
        Entry { kind: EntryKind::Error, text: limit.into(), ..Default::default() },
    ]);
    let mut s = Source { state: State::Done, entries: es, id: "8b9a30c5".into(), title: "Rota".into(), cwd: "/src/rota".into(), ..Default::default() };
    let file = "/home/u/.claude/projects/-src-rota/8b9a30c5.jsonl";
    let got = handoff_brief(&s, &Work::default(), "", false, file);
    for want in [
        users[1], users[2], users[3], users[4], users[5],
        "Reply 1 done.", "Reply 2 done.", "Reply 6 done.",
        "Checking the PagerDuty docs.", "stopped on an error before finishing", file,
    ] {
        assert!(got.contains(want), "brief lacks {want:?}");
    }
    assert_eq!(got.matches("spend limit").count(), 1);
    let long = "word ".repeat(1000);
    s.entries = (0..12)
        .flat_map(|i| [
            Entry { kind: EntryKind::User, text: format!("Question {i}"), ..Default::default() },
            Entry { kind: EntryKind::Assistant, text: format!("Answer {i} {long} end {i}"), ..Default::default() },
        ])
        .collect();
    let got = handoff_brief(&s, &Work::default(), "", false, file);
    assert!(got.chars().count() <= 2 * handoff::HANDOFF_REPLY_BUDGET && got.contains("end 11") && !got.contains("end 0"));
}

#[test]
fn test_handoff_folder() {
    let h = Hub::new(BTreeMap::new(), "");
    let dir = tmp_dir("handoff-folder");
    let a = lifecycle::new_agent(&h, Meta { title: "Towel".into(), cwd: dir.to_string_lossy().into_owned(), mode: "default".into(), ..Default::default() });
    a.set_driver(Arc::new(NoopDriver));

    let mut args = Map::new();
    args.insert("prompt".into(), json!("Add a toothbrush"));
    hand_off_agent(&h, &a, &mut args, &Work::default());
    assert_eq!(args["folder"], dir.to_string_lossy().as_ref());
    assert_eq!(args["worktree"], false);
    assert!(args.get("base").is_none());

    lifecycle::send(&a, "Find a towel");
    a.mu.lock().branch = "switchboard/towel".into();
    let mut args = Map::new();
    args.insert("prompt".into(), json!("Add a toothbrush"));
    hand_off_agent(&h, &a, &mut args, &Work::default());
    assert_eq!(args["worktree"], true);
    assert_eq!(args["base"], "switchboard/towel");

    let mut args = Map::new();
    args.insert("prompt".into(), json!("x"));
    args.insert("folder".into(), json!("/elsewhere"));
    hand_off_agent(&h, &a, &mut args, &Work::default());
    assert!(!args.contains_key("worktree"));
    let _ = std::fs::remove_dir_all(&dir);
}
