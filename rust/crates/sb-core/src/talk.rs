//! Conversations about a change: Explain, Critique or Ask a read-only session about a hunk
//! another session made. Port of talk.go.

use std::path::Path;
use std::sync::Arc;

use crate::agent::{new_id, Agent, Snapshot};
use crate::hub::Hub;
use crate::notes::{match_note, Changes, PlacedNote};
use crate::time::GoTime;
use crate::types::{Entry, EntryKind, FileDiff, Meta};

pub use crate::types::{About, DiffLine};

pub const TALK_ROLES: [&str; 3] = ["Explain", "Critique", "Ask"];

/// The instruction each role opens its prompt with.
pub fn talk_ask(role: &str) -> Option<&'static str> {
    match role {
        "Explain" => Some("Explain this change to the user: what it does, how it fits the code around it, and why it was likely made this way. Keep it short and concrete."),
        "Critique" => Some("Review this change critically. Look for bugs, missed cases, and simpler or safer ways to do it. Say plainly what is wrong and what you would do instead, or say that nothing is wrong."),
        "Ask" => Some("Answer the user's question about this change."),
        _ => None,
    }
}

/// Tools a conversation about a change may not use: it is read-only.
pub const TALK_BLOCKED: &str = "Bash,Edit,MultiEdit,Write,NotebookEdit,ExitPlanMode";

/// Collapses runs of whitespace, so a patch with tabs turned to spaces still matches.
pub fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether absolute path `abs` is `rel` or ends in it.
pub fn same_path(abs: &str, rel: &str) -> bool {
    abs == rel || abs.ends_with(&format!("/{rel}"))
}

/// Go's dist: the distance between two line numbers.
pub fn dist(a: i64, b: i64) -> i64 {
    (a - b).abs()
}

/// The new-side and old-side line spans of the changed lines, or of all lines when none
/// changed.
pub fn spans(lines: &[DiffLine]) -> ([i64; 2], [i64; 2]) {
    let grow = |sp: &mut [i64; 2], n: i64| {
        if n <= 0 {
            return;
        }
        if sp[0] == 0 || n < sp[0] {
            sp[0] = n;
        }
        sp[1] = sp[1].max(n);
    };
    let (mut new_span, mut old_span) = ([0i64; 2], [0i64; 2]);
    for only in [true, false] {
        for l in lines {
            if only && l.kind != b'+' && l.kind != b'-' {
                continue;
            }
            if l.kind != b'-' {
                grow(&mut new_span, l.new);
            }
            if l.kind != b'+' {
                grow(&mut old_span, l.old);
            }
        }
        if new_span[0] > 0 || old_span[0] > 0 {
            return (new_span, old_span);
        }
    }
    (new_span, old_span)
}

fn keep_row(changed_only: bool, kind: u8) -> bool {
    kind == b'+' || kind == b'-' || !changed_only && kind == b' '
}

/// The new-side number of the first added line, or 0.
pub fn added_pos(lines: &[DiffLine]) -> i64 {
    lines.iter().find(|l| l.kind == b'+').map_or(0, |l| l.new)
}

/// The rows a conversation remembers its hunk by: the changed lines with their kind, or
/// every line when none changed.
pub fn talk_rows(lines: &[DiffLine]) -> Vec<String> {
    let changed_only = lines.iter().any(|l| keep_row(true, l.kind));
    lines
        .iter()
        .filter(|l| keep_row(changed_only, l.kind))
        .map(|l| format!("{}{}", l.kind as char, l.text))
        .collect()
}

/// Every [from, to] index range of `lines` where the conversation's rows match.
pub fn talk_matches(a: &About, lines: &[DiffLine]) -> Vec<[usize; 2]> {
    if a.rows.is_empty() {
        return vec![];
    }
    let changed_only = a.rows.iter().any(|r| r.starts_with('+') || r.starts_with('-'));
    let idx: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| keep_row(changed_only, l.kind)).map(|(i, _)| i).collect();
    let mut out = vec![];
    let n = a.rows.len();
    let mut i = 0;
    while i + n <= idx.len() {
        let ok = a.rows.iter().enumerate().all(|(k, r)| {
            let l = &lines[idx[i + k]];
            let rb = r.as_bytes();
            !rb.is_empty() && l.kind == rb[0] && squash(&l.text) == squash(&r[1..])
        });
        if ok {
            out.push([idx[i], idx[i + n - 1]]);
        }
        i += 1;
    }
    out
}

/// The match nearest the conversation's remembered position.
pub fn locate_talk(a: &About, lines: &[DiffLine]) -> Option<(usize, usize)> {
    let ms = talk_matches(a, lines);
    let mut best = *ms.first()?;
    for m in &ms[1..] {
        if dist(added_pos(&lines[m[0]..=m[1]]), a.pos) < dist(added_pos(&lines[best[0]..=best[1]]), a.pos) {
            best = *m;
        }
    }
    Some((best[0], best[1]))
}

/// Where new-side line `p` moves after a later edit `changed`; 0 when the edit removed it.
pub fn shift_line(p: i64, changed: &[DiffLine]) -> i64 {
    if !changed.iter().any(|l| l.old > 0 || l.new > 0) {
        return p;
    }
    let mut delta = 0;
    for l in changed {
        if l.kind == b'-' && l.old == p {
            return 0;
        } else if l.kind == b'-' && l.old < p {
            delta -= 1;
        } else if l.kind == b'+' && l.new <= p + delta {
            delta += 1;
        }
    }
    p + delta
}

/// " line 4" or " lines 4-9" for the conversation's span, "" when it has none.
pub fn about_span(a: &About) -> String {
    let sp = if a.new[0] == 0 { a.old } else { a.new };
    if sp[0] == 0 {
        String::new()
    } else if sp[0] == sp[1] {
        format!(" line {}", sp[0])
    } else {
        format!(" lines {}-{}", sp[0], sp[1])
    }
}

/// Go `mapThrough(es, k, file, p)`.
pub fn map_through(es: &[Entry], k: usize, file: &str, mut p: i64) -> i64 {
    for later in &es[k + 1..] {
        for d in &later.diff {
            if p > 0 && same_path(&d.path, file) {
                p = shift_line(p, &d.changed);
            }
        }
    }
    p
}

/// Go `madeHere(a, es, k, d)`.
pub fn made_here(a: &About, es: &[Entry], k: usize, d: &FileDiff) -> bool {
    for m in talk_matches(a, &d.changed) {
        if map_through(es, k, &a.path, added_pos(&d.changed[m[0]..=m[1]])) == a.pos {
            return true;
        }
    }
    false
}

/// Go `requestFor(es, about)`.
pub fn request_for(es: &[Entry], about: &About) -> String {
    let mut last = String::new();
    let mut found = String::new();
    for (k, e) in es.iter().enumerate() {
        if e.kind == EntryKind::User {
            last = e.text.clone();
        }
        for d in &e.diff {
            if same_path(&d.path, &about.path) && made_here(about, es, k, d) {
                found = last.clone();
            }
        }
    }
    found
}

/// Go `talkPrompt(ask, text, o, about, lines)`.
pub fn talk_prompt(ask: &str, text: &str, o: &Snapshot, about: &About, lines: &[DiffLine]) -> String {
    let mut b = format!("{ask}\n\n");
    if !text.is_empty() {
        b += &format!("The user says: {text}\n\n");
    }
    b += &format!(
        "The change is in {}{}, made by another session, {}, in this folder.\n",
        about.path,
        about_span(about),
        crate::effort::go_quote(&o.meta.title)
    );
    let req = request_for(&o.entries, about);
    if !req.is_empty() {
        b += &format!("The user's request that led to it: {}\n", crate::effort::go_quote(&req));
    }
    let mut notes = Vec::new();
    for n in &o.meta.notes {
        let pn = PlacedNote { note: n.clone(), at: n.start, last: n.end() };
        if same_path(&about.path, &n.path) && match_note(lines, &pn).is_some() {
            notes.push(format!("- {}", n.text));
        }
    }
    if !notes.is_empty() {
        b += &format!("Notes that session left on these lines, on why it made them this way:\n{}\n", notes.join("\n"));
    }
    b += "\n```diff\n";
    for l in lines {
        match l.kind {
            b'+' | b'-' | b' ' => {
                b.push(l.kind as char);
                b += &l.text;
                b.push('\n');
            }
            b'@' => {
                b += &l.text;
                b.push('\n');
            }
            _ => {}
        }
    }
    b += "```\n\nRead the code around the change as you need. Do not edit files: this conversation is read-only.";
    b
}

impl Hub {
    /// Go `Hub.agentByID(id)`.
    pub fn agent_by_id(&self, id: &str) -> Option<Arc<Agent>> {
        self.agents().into_iter().find(|a| a.snapshot().meta.id == id)
    }

    /// Go `Hub.StartTalk(orig, role, text, file, lines)`.
    pub fn start_talk(
        self: &Arc<Self>,
        orig: &Arc<Agent>,
        role: &str,
        text: &str,
        file: &str,
        lines: &[DiffLine],
    ) -> anyhow::Result<Arc<Agent>> {
        let Some(ask) = talk_ask(role) else {
            anyhow::bail!("unknown role {}", crate::effort::go_quote(role));
        };
        let text = text.trim();
        if role == "Ask" && text.is_empty() {
            anyhow::bail!("write the question to ask");
        }
        let o = orig.snapshot();
        let (new_span, old_span) = spans(lines);
        let mut about = About {
            session: o.meta.id.clone(),
            role: role.to_string(),
            path: file.to_string(),
            new: new_span,
            old: old_span,
            rows: talk_rows(lines),
            pos: added_pos(lines),
        };
        if let Some(c) = self.changes_of(orig) {
            if let Some(fd) = c.find(&[file.to_string()], "new") {
                if let Some((from, to)) = locate_talk(&about, &fd.lines) {
                    about.pos = added_pos(&fd.lines[from..=to]);
                }
            }
        }
        let base = Path::new(file)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| file.to_string());
        let meta = Meta {
            id: new_id(),
            provider: o.meta.provider.clone(),
            title: format!("{role} · {base}"),
            cwd: o.meta.cwd.clone(),
            host: o.meta.host.clone(),
            account: o.meta.account.clone(),
            mode: "plan".into(),
            goal: o.meta.goal.clone(),
            about: Some(about.clone()),
            created: GoTime::now(),
            ..Default::default()
        };
        self.check_policy_mode(&meta.host, &meta.cwd, &meta.mode)?;
        let a = Agent::new(Arc::downgrade(self), meta);
        self.mu.lock().agents.push(a.clone());
        self.save();
        self.each(|v| v.agent_added(&a));

        let prompt = talk_prompt(ask, text, &o, &about, lines);
        {
            let mut i = a.mu.lock();
            i.add_entry(Entry { kind: EntryKind::User, text: prompt.clone(), from: "user".into(), ..Default::default() });
        }
        a.changed();
        if self.drivers.read().is_some() {
            let a2 = a.clone();
            std::thread::spawn(move || {
                if a2.mu.lock().p.is_none() {
                    if let Ok(p) = a2.drv().launch(&a2) {
                        a2.mu.lock().p = Some(p);
                    } else {
                        return;
                    }
                }
                let _ = a2.drv().send(&a2, &prompt, &[]);
            });
        }
        Ok(a)
    }

    /// Go `Hub.SendToOriginal(talk)`.
    pub fn send_to_original(self: &Arc<Self>, talk: &Arc<Agent>) -> anyhow::Result<()> {
        let s = talk.snapshot();
        let Some(about) = &s.meta.about else {
            anyhow::bail!("this session is not about a change");
        };
        let Some(orig) = self.agent_by_id(&about.session) else {
            anyhow::bail!("the session that made the change is gone");
        };
        let mut reply = String::new();
        for e in &s.entries {
            if e.kind == EntryKind::Assistant && !e.text.trim().is_empty() {
                reply = e.text.clone();
            }
        }
        if reply.is_empty() {
            anyhow::bail!("there is no reply to send yet");
        }
        let msg = format!(
            "From a {} conversation about your change to {}{}:\n\n{}",
            about.role,
            about.path,
            about_span(about),
            reply
        );
        {
            let mut i = orig.mu.lock();
            i.add_entry(Entry { kind: EntryKind::User, text: msg.clone(), from: "user".into(), ..Default::default() });
        }
        orig.changed();
        if self.drivers.read().is_some() {
            let o2 = orig.clone();
            std::thread::spawn(move || {
                let _ = o2.drv().send(&o2, &msg, &[]);
            });
        }
        Ok(())
    }

    /// Go `talksOn(h, orig, file, all, lo, hi)`.
    pub fn talks_on(&self, orig: &Arc<Agent>, file: &str, all: &[DiffLine], lo: usize, hi: usize) -> Vec<Arc<Agent>> {
        let id = orig.snapshot().meta.id;
        let mut out = Vec::new();
        for a in self.agents() {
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

    /// Go `talksOnEdit(h, orig, es, k, d)`.
    pub fn talks_on_edit(&self, orig: &Arc<Agent>, es: &[Entry], k: usize, d: &FileDiff) -> Vec<Arc<Agent>> {
        let id = orig.snapshot().meta.id;
        let mut out = Vec::new();
        for a in self.agents() {
            let Some(ab) = a.snapshot().meta.about else { continue };
            if ab.session == id
                && (same_path(&d.path, &ab.path) || same_path(&ab.path, &d.path))
                && made_here(&ab, es, k, d)
            {
                out.push(a);
            }
        }
        out
    }

    /// Go `Hub.settleTalks(orig, c)`.
    pub fn settle_talks(&self, orig: &Arc<Agent>, c: &Changes) {
        if c.no_git || !c.err.is_empty() {
            return;
        }
        let id = orig.snapshot().meta.id;
        let mut moved = false;
        for t in self.agents() {
            let Some(ab) = t.snapshot().meta.about else { continue };
            if ab.session != id {
                continue;
            }
            let Some(fd) = c.find(std::slice::from_ref(&ab.path), "new") else { continue };
            let Some((from, to)) = locate_talk(&ab, &fd.lines) else { continue };
            let pos = added_pos(&fd.lines[from..=to]);
            if pos != ab.pos {
                let mut next = ab;
                next.pos = pos;
                t.mu.lock().meta.about = Some(next);
                moved = true;
            }
        }
        if moved {
            self.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn l(kind: char, old: i64, new: i64, text: &str) -> DiffLine {
        DiffLine { kind: kind as u8, old, new, text: text.into() }
    }

    #[test]
    fn a_hunk_is_remembered_by_its_changed_rows_and_found_again_where_it_moved() {
        let hunk = vec![l(' ', 3, 3, "a"), l('-', 4, 0, "b"), l('+', 0, 4, "B\t1"), l(' ', 5, 5, "c")];
        let (new_span, old_span) = spans(&hunk);
        assert_eq!((new_span, old_span), ([4, 4], [4, 4]));
        let about = About { rows: talk_rows(&hunk), pos: added_pos(&hunk), new: new_span, old: old_span, ..Default::default() };
        assert_eq!(about.rows, ["-b", "+B\t1"]);
        assert_eq!(about_span(&about), " line 4");
        // The same change further down, with tabs turned to spaces, and once more far away.
        let later = vec![
            l('+', 0, 1, "x"), l(' ', 1, 2, "y"), l('-', 4, 0, "b"), l('+', 0, 6, "B  1"),
            l(' ', 9, 9, "z"), l('-', 40, 0, "b"), l('+', 0, 41, "B 1"),
        ];
        assert_eq!(talk_matches(&about, &later), [[2, 3], [5, 6]]);
        assert_eq!(locate_talk(&about, &later), Some((2, 3)));
        assert_eq!(locate_talk(&About { rows: vec!["+nope".into()], ..Default::default() }, &later), None);
    }

    #[test]
    fn a_line_shifts_with_later_edits_and_is_lost_when_removed() {
        let edit = vec![l('+', 0, 1, "new top"), l('-', 7, 0, "gone")];
        assert_eq!(shift_line(5, &edit), 6);
        assert_eq!(shift_line(7, &edit), 0);
        assert_eq!(shift_line(9, &edit), 9);
        assert_eq!(shift_line(5, &[l('+', 0, 0, "unnumbered")]), 5);
    }

    #[test]
    fn spans_fall_back_to_context_lines() {
        let ctx = vec![l(' ', 3, 5, "a"), l(' ', 4, 6, "b")];
        assert_eq!(spans(&ctx), ([5, 6], [3, 4]));
        assert_eq!(talk_rows(&ctx), [" a", " b"]);
        assert_eq!(about_span(&About { old: [3, 4], ..Default::default() }), " lines 3-4");
        assert!(same_path("/r/a/b.go", "a/b.go") && !same_path("/r/xa/b.go", "a/b.go"));
    }

    // ---------------------------------------------------------------- talk tests from notes_test.go

    const DRIVE_BEFORE: &str = "package drive\n\nimport \"time\"\n\ntype Config struct {\n\tJumpMinutes int\n}\n\nfunc Jump(cfg Config) time.Duration {\n\treturn time.Duration(cfg.JumpMinutes) * time.Second\n}\n";
    const DRIVE_PATH: &str = "src/drive/improbability.go";
    const MINUTES_WHY: &str = "The config field is in minutes; the Vogon spec says seconds but every caller passes minutes.";

    struct TalkFixture {
        _repo: tempfile::TempDir,
        _state: tempfile::TempDir,
        dir: String,
        h: Arc<Hub>,
        zaphod: Arc<Agent>,
        c: Changes,
    }

    fn talk_setup() -> TalkFixture {
        let repo = tempfile::tempdir().unwrap();
        let p = repo.path();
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
            assert!(st.status.success());
        };
        run(&["init", "-q"]);
        std::fs::create_dir_all(p.join("src/drive")).unwrap();
        std::fs::write(p.join(DRIVE_PATH), DRIVE_BEFORE).unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "init"]);

        let dir = p.to_string_lossy().into_owned();
        let state = tempfile::tempdir().unwrap();
        let h = Hub::new(Default::default(), state.path().join("state.json").to_str().unwrap());
        let zaphod = Agent::new(
            Arc::downgrade(&h),
            Meta {
                id: new_id(),
                title: "Zaphod".into(),
                provider: "codex".into(),
                goal: "Find the Question".into(),
                cwd: dir.clone(),
                repo: dir.clone(),
                ..Default::default()
            },
        );
        h.mu.lock().agents.push(zaphod.clone());
        let cp = sb_repo::Direct::default()
            .checkpoint(&dir, &sb_repo::checkpoint_ref(&zaphod.meta().id, 0))
            .unwrap();
        zaphod.mu.lock().meta.checkpoints = vec![cp];
        std::fs::write(p.join(DRIVE_PATH), DRIVE_BEFORE.replacen("time.Second", "time.Minute", 1)).unwrap();

        let args = serde_json::json!({"path": DRIVE_PATH, "start": 10.0, "note": MINUTES_WHY})
            .as_object()
            .unwrap()
            .clone();
        zaphod.annotate(&args).unwrap();

        let abs = p.join(DRIVE_PATH).to_string_lossy().into_owned();
        let patch: Vec<FileDiff> = sb_repo::diff::claude_patch_diff(&serde_json::json!({
            "filePath": abs,
            "structuredPatch": [{
                "oldStart": 9, "oldLines": 3, "newStart": 9, "newLines": 3,
                "lines": [
                    " func Jump(cfg Config) time.Duration {",
                    "-\treturn time.Duration(cfg.JumpMinutes) * time.Second",
                    "+\treturn time.Duration(cfg.JumpMinutes) * time.Minute",
                    " }"
                ]
            }]
        }))
        .into_iter()
        .map(crate::notes::from_repo_file_diff)
        .collect();
        zaphod.mu.lock().entries = vec![
            Entry { kind: EntryKind::User, text: "Tea first, then towels.".into(), ..Default::default() },
            Entry { kind: EntryKind::User, text: "The drive cuts out after 42 seconds. Fix the timeout.".into(), ..Default::default() },
            Entry { kind: EntryKind::Tool, tool: "Edit".into(), rev: 1, diff: patch, ..Default::default() },
            Entry { kind: EntryKind::User, text: "Now update the Guide entry.".into(), ..Default::default() },
        ];
        let c = h.compute_for(&zaphod);
        h.store_changes(&zaphod, c.clone());
        TalkFixture { _repo: repo, _state: state, dir, h, zaphod, c }
    }

    fn first_prompt(a: &Arc<Agent>) -> String {
        a.snapshot()
            .entries
            .into_iter()
            .find(|e| e.kind == EntryKind::User)
            .expect("no first message")
            .text
    }

    #[test]
    fn critique_starts_a_read_only_session_in_the_originals_goal_about_the_hunk() {
        let fx = talk_setup();
        let talk = fx
            .h
            .start_talk(&fx.zaphod, "Critique", "Is minutes right for the Vogon fleet too?", DRIVE_PATH, &fx.c.files[0].lines)
            .unwrap();
        let m = talk.snapshot().meta;
        assert_eq!(m.mode, "plan");
        assert_eq!(m.provider, "codex");
        assert_eq!(m.cwd, fx.dir);
        assert_eq!(m.goal, "Find the Question");
        assert!(m.worktree.is_empty());
        assert_eq!(m.title, "Critique · improbability.go");
        let ab = m.about.expect("about missing");
        assert_eq!((ab.session, ab.role, ab.path, ab.new, ab.old), (fx.zaphod.meta().id, "Critique".into(), DRIVE_PATH.into(), [10, 10], [10, 10]));
        assert!(fx.h.agents().iter().any(|a| Arc::ptr_eq(a, &talk)));

        let p = first_prompt(&talk);
        for want in [
            "Review this change critically",
            "Is minutes right for the Vogon fleet too?",
            DRIVE_PATH,
            "-\treturn time.Duration(cfg.JumpMinutes) * time.Second",
            "+\treturn time.Duration(cfg.JumpMinutes) * time.Minute",
            MINUTES_WHY,
            "The drive cuts out after 42 seconds. Fix the timeout.",
            "Do not edit",
        ] {
            assert!(p.contains(want), "first prompt lacks {want:?}:\n{p}");
        }
        for not in ["Tea first", "Guide entry"] {
            assert!(!p.contains(not), "first prompt quotes unrelated message {not:?}");
        }
    }

    #[test]
    fn explain_and_ask_use_their_own_instructions_and_ask_needs_a_question() {
        let fx = talk_setup();
        assert!(fx.h.start_talk(&fx.zaphod, "Ask", "  ", DRIVE_PATH, &fx.c.files[0].lines).is_err());
        assert!(fx.h.start_talk(&fx.zaphod, "Recite poetry", "", DRIVE_PATH, &fx.c.files[0].lines).is_err());
        let explain = fx.h.start_talk(&fx.zaphod, "Explain", "", DRIVE_PATH, &fx.c.files[0].lines[4..6]).unwrap();
        let p = first_prompt(&explain);
        assert!(p.contains("Explain this change") && !p.contains("Review this change critically"));
        let ab = explain.snapshot().meta.about.unwrap();
        assert_eq!((ab.new, ab.old), ([10, 10], [10, 10]));
        let ask = fx.h.start_talk(&fx.zaphod, "Ask", "Why not hours?", DRIVE_PATH, &fx.c.files[0].lines).unwrap();
        let p = first_prompt(&ask);
        assert!(p.contains("Answer the user's question") && p.contains("Why not hours?"));
    }

    #[test]
    fn send_to_original_passes_the_conclusion_to_the_original_session() {
        let fx = talk_setup();
        let talk = fx.h.start_talk(&fx.zaphod, "Critique", "", DRIVE_PATH, &fx.c.files[0].lines).unwrap();
        assert!(fx.h.send_to_original(&talk).is_err());
        {
            let mut i = talk.mu.lock();
            i.entries.push(Entry { kind: EntryKind::Assistant, text: "Looks wrong.".into(), ..Default::default() });
            i.entries.push(Entry { kind: EntryKind::Assistant, text: "Minutes is right, but Jump should reject negative values.".into(), ..Default::default() });
        }
        fx.h.send_to_original(&talk).unwrap();
        let last = fx
            .zaphod
            .snapshot()
            .entries
            .into_iter()
            .rev()
            .find(|e| e.kind == EntryKind::User)
            .unwrap();
        assert!(last.text.contains("Minutes is right, but Jump should reject negative values."));
        assert!(last.text.contains("Critique") && last.text.contains(DRIVE_PATH));
        assert!(!last.text.contains("Looks wrong."));

        fx.h.mu.lock().agents.retain(|a| !Arc::ptr_eq(a, &fx.zaphod));
        assert!(fx.h.send_to_original(&talk).unwrap_err().to_string().contains("gone"));
    }

    #[test]
    fn a_hunk_shows_its_conversations() {
        let fx = talk_setup();
        let talk = fx.h.start_talk(&fx.zaphod, "Critique", "", DRIVE_PATH, &fx.c.files[0].lines[3..5]).unwrap();
        let got = fx.h.talks_on(&fx.zaphod, DRIVE_PATH, &fx.c.files[0].lines, 0, fx.c.files[0].lines.len() - 1);
        assert_eq!(got.len(), 1);
        assert!(Arc::ptr_eq(&got[0], &talk));
        assert!(fx.h.talks_on(&fx.zaphod, "src/babel/fish.go", &fx.c.files[0].lines, 0, fx.c.files[0].lines.len() - 1).is_empty());
    }

    #[test]
    fn conversations_match_claudes_patch_where_tabs_become_spaces() {
        let fx = talk_setup();
        let abs = std::path::Path::new(&fx.dir).join(DRIVE_PATH).to_string_lossy().into_owned();
        let patch: Vec<FileDiff> = sb_repo::diff::claude_patch_diff(&serde_json::json!({
            "filePath": abs,
            "structuredPatch": [{
                "oldStart": 10, "oldLines": 1, "newStart": 10, "newLines": 1,
                "lines": [
                    "-  return time.Duration(cfg.JumpMinutes) * time.Second",
                    "+  return time.Duration(cfg.JumpMinutes) * time.Minute"
                ]
            }]
        }))
        .into_iter()
        .map(crate::notes::from_repo_file_diff)
        .collect();
        fx.zaphod.mu.lock().entries[2].diff = patch;

        let talk = fx.h.start_talk(&fx.zaphod, "Critique", "", DRIVE_PATH, &fx.c.files[0].lines).unwrap();
        assert!(first_prompt(&talk).contains("Fix the timeout."));
        let es = fx.zaphod.snapshot().entries;
        assert_eq!(fx.h.talks_on_edit(&fx.zaphod, &es, 2, &es[2].diff[0]).len(), 1);

        let inline = fx.h.start_talk(&fx.zaphod, "Explain", "", DRIVE_PATH, &es[2].diff[0].lines).unwrap();
        assert!(first_prompt(&inline).contains(MINUTES_WHY));
    }
}
