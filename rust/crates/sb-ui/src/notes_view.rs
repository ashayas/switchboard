//! Port of notes_view.go: anchoring agent reasoning notes onto diff rows (both Changes pane
//! and inline edit diffs), note navigation (next/prev/first/go-to), note badges, Hide/Show
//! toggle, and dismissing notes.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use caution::{button, glass, hstack, label, panel, px, Align, Node, Span, A};
use sb_core::notes::{changed_in, locate, split_lines};
use sb_core::{Agent, DiffLine, FileDiff, Hub, Note};

use crate::changes_view::{changes_of, Changes, ChangesPane, ChangesPaneRef};
use crate::diffview::NoteSpot;
use crate::measure::{icon, text_w};
use crate::view::{fill, View, SHIFT_LABEL};

pub const IC_NOTE: &str = "\u{e117}";
pub const INLINE_DIFF_MAX: usize = 20;

/// Port of Go `placedNote` (notes.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlacedNote {
    pub note: Note,
    pub at: i64,
    pub last: i64,
}

/// Port of Go `noteRef` (notes_view.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NoteRef {
    pub path: String,
    pub id: String,
}

/// Port of Go `onSide(l, side)`.
pub fn on_side(l: &DiffLine, side: &str) -> Option<i64> {
    match side {
        "new" if l.kind == b'+' || l.kind == b' ' => Some(l.new),
        "old" if l.kind == b'-' || l.kind == b' ' => Some(l.old),
        _ => None,
    }
}

/// Port of Go `changeSpots(fd, notes)`.
pub fn change_spots(fd: &FileDiff, notes: &[PlacedNote]) -> Vec<NoteSpot> {
    let mut out = Vec::new();
    for n in notes {
        if n.note.path != fd.path {
            continue;
        }
        let mut sp = NoteSpot {
            id: n.note.id.clone(),
            text: n.note.text.clone(),
            side: n.note.side.clone(),
            from: -1,
            after: 0,
        };
        for (i, l) in fd.lines.iter().enumerate() {
            if let Some(no) = on_side(l, &n.note.side) {
                if no >= n.at && no <= n.last {
                    if sp.from < 0 {
                        sp.from = i as i32;
                    }
                    sp.after = i as i32;
                }
            }
        }
        if sp.from >= 0 {
            out.push(sp);
        }
    }
    out
}

/// Port of Go `samePath(abs, rel)`.
pub fn same_path(abs: &str, rel: &str) -> bool {
    abs == rel || abs.ends_with(&format!("/{rel}"))
}

/// Port of Go `shortPath(p)` (agent.go).
pub(crate) fn short_path(p: &str) -> String {
    let mut s = p.to_string();
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() && s.starts_with(&home) {
            s = format!("~{}", &s[home.len()..]);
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

/// Port of Go `inlineSpots(ds, notes)`.
pub fn inline_spots(ds: &[FileDiff], notes: &[PlacedNote]) -> (Vec<DiffLine>, Vec<NoteSpot>, bool) {
    let mut lines: Vec<DiffLine> = Vec::new();
    let mut spots: Vec<NoteSpot> = Vec::new();
    let mut more = false;
    for d in ds {
        if ds.len() > 1 {
            lines.push(DiffLine {
                kind: b'@',
                text: short_path(&d.path),
                ..Default::default()
            });
        }
        for n in notes {
            if !same_path(&d.path, &n.note.path) {
                continue;
            }
            if let Some(mut sp) = match_note(&d.lines, n) {
                sp.from += lines.len() as i32;
                sp.after += lines.len() as i32;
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
    let len = lines.len() as i32;
    spots.retain(|sp| sp.after < len);
    (lines, spots, more)
}

/// Port of Go `squash(s)`.
pub fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Port of Go `matchNote(lines, n)`.
pub fn match_note(lines: &[DiffLine], n: &PlacedNote) -> Option<NoteSpot> {
    let changed = if n.note.side == "old" { b'-' } else { b'+' };
    let want: Vec<i64> = if n.note.changed.is_empty() {
        (0..n.note.lines.len() as i64).collect()
    } else {
        n.note.changed.clone()
    };
    if want.is_empty() || n.note.lines.is_empty() {
        return None;
    }
    let lo = want[0].max(0) as usize;
    let hi = (*want.last().unwrap()).max(0) as usize;
    if lo > hi || hi >= n.note.lines.len() {
        return None;
    }
    let core: Vec<String> = n.note.lines[lo..=hi]
        .iter()
        .map(|s| squash(&sb_repo::clip_bytes(s, sb_repo::LINE_BYTES)))
        .collect();
    let mut run: Vec<usize> = Vec::new();
    let try_run = |run: &[usize]| -> Option<NoteSpot> {
        if core.len() > run.len() {
            return None;
        }
        for i in 0..=run.len() - core.len() {
            let mut ok = true;
            for (k, s) in core.iter().enumerate() {
                let l = &lines[run[i + k]];
                if squash(&l.text) != *s
                    || (want.contains(&((lo + k) as i64)) && l.kind != changed)
                {
                    ok = false;
                    break;
                }
            }
            if ok {
                return Some(NoteSpot {
                    id: n.note.id.clone(),
                    text: n.note.text.clone(),
                    side: n.note.side.clone(),
                    from: run[i] as i32,
                    after: run[i + core.len() - 1] as i32,
                });
            }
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

/// Port of Go `placeNotes(notes, c)` (notes.go): anchors notes against `c` using git show.
pub fn place_notes(notes: &[Note], c: &Changes) -> (Vec<PlacedNote>, HashSet<String>) {
    if notes.is_empty() || c.no_git || !c.err.is_empty() {
        return (Vec::new(), HashSet::new());
    }
    if c.from.is_empty() {
        let gone = notes.iter().map(|n| n.id.clone()).collect();
        return (Vec::new(), gone);
    }
    let mut by_path: std::collections::HashMap<&str, &FileDiff> = std::collections::HashMap::new();
    for f in &c.files {
        by_path.insert(f.path.as_str(), f);
    }
    let direct = sb_repo::Direct::default();
    let mut shown = Vec::new();
    let mut gone = HashSet::new();
    for n in notes {
        let Some(fd) = by_path.get(n.path.as_str()) else {
            gone.insert(n.id.clone());
            continue;
        };
        if fd.too_large || fd.binary || fd.more > 0 {
            continue;
        }
        let rev = if n.side == "old" { &c.from } else { &c.tree };
        let Ok(body) = direct.show(&c.top, &format!("{rev}:{}", n.path)) else {
            gone.insert(n.id.clone());
            continue;
        };
        let src = split_lines(&body);
        let at = locate(&src, n);
        if at == 0 {
            gone.insert(n.id.clone());
            continue;
        }
        let last = at + n.lines.len() as i64 - 1;
        if !changed_in(&fd.lines, &n.side, at, last) {
            gone.insert(n.id.clone());
            continue;
        }
        let mut placed_note = n.clone();
        placed_note.start = at;
        shown.push(PlacedNote {
            note: placed_note,
            at,
            last,
        });
    }
    (shown, gone)
}

/// Port of Go `(a *Agent) SetNotesHidden(on bool)`.
pub fn set_notes_hidden(a: &Arc<Agent>, on: bool) {
    {
        let mut inner = a.mu.lock();
        inner.meta.notes_hidden = on;
    }
    if let Some(hub) = a.hub() {
        hub.save();
        hub.notify(a);
    }
}

/// Port of Go `(a *Agent) DismissNote(id string)` (notes.go).
pub fn dismiss_note(a: &Arc<Agent>, id: &str) {
    let mut changed = false;
    {
        let mut inner = a.mu.lock();
        if let Some(pos) = inner.meta.notes.iter().position(|n| n.id == id) {
            let mut n = inner.meta.notes.remove(pos);
            n.text.clear();
            inner.meta.dismissed.push(n);
            changed = true;
        }
    }
    if changed {
        if let Some(hub) = a.hub() {
            hub.save();
            hub.notify(a);
        }
    }
}

/// Port of Go `noteCount(n)`.
pub fn note_count(n: usize) -> String {
    if n == 1 {
        "1 note".to_string()
    } else {
        format!("{n} notes")
    }
}

/// Port of Go `noteBadgeW(n)`.
pub fn note_badge_w(n: usize) -> f64 {
    if n == 0 {
        return 0.0;
    }
    text_w(&n.to_string(), 11.0, false) + 28.0
}

/// Port of Go `noteSpans(n)`.
pub fn note_spans(n: usize) -> Vec<Span> {
    if n == 0 {
        return Vec::new();
    }
    vec![
        Span::new("  "),
        Span::new(IC_NOTE).font("Lucide").color("$accent"),
        Span::new(format!(" {n}")).color("$accent"),
    ]
}

/// Port of Go `noteSpansW(n, size)`.
pub fn note_spans_w(n: usize, size: f64) -> f64 {
    if n == 0 {
        return 0.0;
    }
    text_w("  ", size, false) + size + text_w(&format!(" {n}"), size, false)
}

/// Port of Go `notesIn(notes, path)`.
pub fn notes_in(notes: &[PlacedNote], path: &str) -> usize {
    notes.iter().filter(|p| p.note.path == path).count()
}

/// Port of Go `arrowButton(arrow, tip, fn)` (find.go).
pub fn arrow_button(arrow: &str, tip: &str, f: impl Fn() + 'static) -> Node {
    panel()
        .w(28.0)
        .h(28.0)
        .radius(7.0)
        .bg("$panelAlt")
        .border("$edgeSoft", 1.0)
        .kids([
            label(arrow).font_size(14.0).color("$inkDim").anchor(A {
                center_x: px(0.0),
                center_y: px(0.0),
                ..A::default()
            }),
            glass()
                .anchor(fill())
                .tip(tip)
                .on_pick(move |_, _, _| f()),
        ])
}

/// Port of Go `(f *focusView) inlineNotes(ds)`.
pub fn inline_notes(hub: &Arc<Hub>, a: &Arc<Agent>, ds: &[FileDiff]) -> Vec<PlacedNote> {
    if ds.is_empty() || a.snapshot().meta.notes_hidden {
        return Vec::new();
    }
    let Some(c) = changes_of(hub, a) else {
        return Vec::new();
    };
    c.notes
}

/// Port of Go `(f *focusView) editNoteCount(ds)`.
pub fn edit_note_count(hub: &Arc<Hub>, a: &Arc<Agent>, ds: &[FileDiff]) -> usize {
    if ds.is_empty() || Arc::ptr_eq(a, &hub.dispatcher) {
        return 0;
    }
    let Some(c) = changes_of(hub, a) else {
        return 0;
    };
    let (_, spots, _) = inline_spots(ds, &c.notes);
    spots.len()
}

impl ChangesPane {
    /// Port of Go `(p *changesPane) toggleNotes()`.
    pub fn toggle_notes(pane: &ChangesPaneRef) {
        let (a, hub) = {
            let p = pane.borrow();
            (p.host.a.clone(), p.host.hub.clone())
        };
        let hidden = !a.snapshot().meta.notes_hidden;
        set_notes_hidden(&a, hidden);
        {
            let mut p = pane.borrow_mut();
            if let Some(c) = changes_of(&hub, &a) {
                p.c = c;
                p.have = true;
            }
        }
        ChangesPane::render(pane);
    }

    /// Port of Go `(p *changesPane) drawNotesButton()`.
    pub fn draw_notes_button(&self, pane_weak: std::rc::Weak<std::cell::RefCell<ChangesPane>>) {
        let Some(notes_btn) = &self.notes_btn else {
            return;
        };
        notes_btn.clear();
        let n = self.c.notes.len();
        let hidden = self.host.a.snapshot().meta.notes_hidden;
        let mut w = 0.0;
        if n > 0 || hidden {
            let lbl = if hidden {
                format!("Show notes ({n})")
            } else {
                "Hide notes".to_string()
            };
            let row = hstack().gap(6.0).align(Align::Center).anchor(fill());
            let order = self.note_order();
            if !order.is_empty() {
                let at = match self.note_at(&order) {
                    Some(i) => format!("Note {} of {}", i + 1, order.len()),
                    None => note_count(order.len()),
                };
                let at_w = text_w(
                    &format!("Note {} of {}", order.len(), order.len()),
                    12.0,
                    false,
                ) + 8.0;
                let w_prev = pane_weak.clone();
                let w_next = pane_weak.clone();
                row.kids([
                    arrow_button("↑", &format!("Previous note ({SHIFT_LABEL}N)"), move || {
                        if let Some(p) = w_prev.upgrade() {
                            ChangesPane::next_note(&p, -1);
                        }
                    }),
                    panel().w(at_w).h(28.0).kids([label(&at)
                        .font_size(12.0)
                        .color("$inkDim")
                        .anchor(A {
                            center_x: px(0.0),
                            center_y: px(0.0),
                            ..A::default()
                        })]),
                    arrow_button("↓", "Next note (N)", move || {
                        if let Some(p) = w_next.upgrade() {
                            ChangesPane::next_note(&p, 1);
                        }
                    }),
                    panel().w(4.0),
                ]);
                w += 28.0 + at_w + 28.0 + 4.0 + 4.0 * 6.0;
            }
            let btn_w = text_w(&lbl, 13.0, false) + 28.0;
            let w_tog = pane_weak;
            row.add(panel().w(btn_w).h(28.0).kids([button(&lbl)
                .tip("Notes the agent wrote on why it changed these lines")
                .on_click(move || {
                    if let Some(p) = w_tog.upgrade() {
                        ChangesPane::toggle_notes(&p);
                    }
                })
                .anchor(fill())]));
            w += btn_w;
            notes_btn.add(row);
        }
        notes_btn.w(w);
        if let Some(titles) = &self.titles {
            titles.anchor(A {
                left: px(58.0),
                right: px(w + 110.0),
                center_y: px(0.0),
                ..A::default()
            });
        }
    }

    /// Port of Go `(p *changesPane) noteBadge(path, n)`.
    pub fn note_badge(
        &self,
        pane_weak: std::rc::Weak<std::cell::RefCell<ChangesPane>>,
        path: &str,
        n: usize,
    ) -> Node {
        if n == 0 {
            return panel().w(0.0);
        }
        let (bg, ink, tip) = if self.host.a.snapshot().meta.notes_hidden {
            (
                "$control",
                "$inkFaint",
                format!("{} from the agent, hidden", note_count(n)),
            )
        } else {
            (
                "$accent",
                "$bg",
                format!("{} from the agent. Click to go to the first.", note_count(n)),
            )
        };
        let path_owned = path.to_string();
        panel()
            .w(note_badge_w(n))
            .h(18.0)
            .radius(9.0)
            .bg(bg)
            .kids([
                hstack()
                    .gap(4.0)
                    .align(Align::Center)
                    .anchor(A {
                        center_x: px(0.0),
                        center_y: px(0.0),
                        ..A::default()
                    })
                    .kids([
                        icon(IC_NOTE, 11.0, ink),
                        label(n.to_string()).font_size(11.0).weight(700).color(ink),
                    ]),
                glass()
                    .hover_fill("$hover")
                    .anchor(fill())
                    .tip(tip)
                    .on_pick(move |_, _, _| {
                        if let Some(p) = pane_weak.upgrade() {
                            ChangesPane::first_note(&p, &path_owned);
                        }
                    }),
            ])
    }

    /// Port of Go `(p *changesPane) spots(fd)`.
    pub fn spots(&self, fd: &FileDiff) -> Vec<NoteSpot> {
        if self.host.a.snapshot().meta.notes_hidden {
            return Vec::new();
        }
        change_spots(fd, &self.c.notes)
    }

    /// Port of Go `(p *changesPane) noteOrder()`.
    pub fn note_order(&self) -> Vec<NoteRef> {
        let mut out = Vec::new();
        for fd in &self.c.files {
            let mut spots = self.spots(fd);
            spots.sort_by_key(|sp| sp.after);
            for sp in spots {
                out.push(NoteRef {
                    path: fd.path.clone(),
                    id: sp.id,
                });
            }
        }
        out
    }

    /// Port of Go `(p *changesPane) noteAt(order)`.
    pub fn note_at(&self, order: &[NoteRef]) -> Option<usize> {
        let focus = self.dv.as_ref().map(|dv| dv.borrow().focus.clone()).unwrap_or_default();
        let target = NoteRef {
            path: self.sel.clone(),
            id: focus,
        };
        order.iter().position(|r| r == &target)
    }

    /// Port of Go `(p *changesPane) nextNote(dir)`.
    pub fn next_note(pane: &ChangesPaneRef, dir: i32) {
        let target = {
            let p = pane.borrow();
            let order = p.note_order();
            if order.is_empty() {
                return;
            }
            let n = order.len() as isize;
            if let Some(i) = p.note_at(&order) {
                let idx = ((i as isize + dir as isize).rem_euclid(n)) as usize;
                order[idx].clone()
            } else {
                let here = p.find(&p.sel).unwrap_or(0);
                let mut next = order
                    .iter()
                    .position(|r| p.find(&r.path).is_some_and(|fi| fi >= here))
                    .unwrap_or(order.len()) as isize;
                if dir < 0 {
                    next += n - 1;
                }
                order[(next.rem_euclid(n)) as usize].clone()
            }
        };
        ChangesPane::go_to_note(pane, target);
    }

    /// Port of Go `(p *changesPane) firstNote(path)`.
    pub fn first_note(pane: &ChangesPaneRef, path: &str) {
        let found = {
            let p = pane.borrow();
            p.note_order().into_iter().find(|r| r.path == path)
        };
        match found {
            Some(r) => ChangesPane::go_to_note(pane, r),
            None => ChangesPane::pick(pane, path),
        }
    }

    /// Port of Go `(p *changesPane) goToNote(r)`.
    pub fn go_to_note(pane: &ChangesPaneRef, r: NoteRef) {
        let need_pick = pane.borrow().sel != r.path;
        if need_pick {
            ChangesPane::pick(pane, &r.path);
            if let Some(row) = pane.borrow().rows.get(&r.path).cloned() {
                row.reveal();
            }
        }
        let dv = pane.borrow().dv.clone();
        if let Some(dv) = dv {
            dv.borrow_mut().reveal(&r.id);
        }
        let weak = Rc::downgrade(pane);
        pane.borrow().draw_notes_button(weak);
    }
}

impl View {
    /// Port of Go `(v *View) nextNote(dir)`.
    pub fn next_note(&mut self, dir: i32) {
        if let Some(pane) = self.focus.get::<ChangesPane>() {
            if pane.borrow().is_open() {
                ChangesPane::next_note(&pane, dir);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changes_view::{
        from_repo_file_diff, set_cached_changes, ChangesHost,
    };
    use crate::diffview::{DiffView, DIFF_ROW_H};
    use crate::note_card::NOTE_CARD_GAP;
    use std::collections::BTreeMap;

    const DRIVE_BEFORE: &str = "package drive\n\nimport \"time\"\n\ntype Config struct {\n\tJumpMinutes int\n}\n\nfunc Jump(cfg Config) time.Duration {\n\treturn time.Duration(cfg.JumpMinutes) * time.Second\n}\n";
    const DRIVE_PATH: &str = "src/drive/improbability.go";
    const MINUTES_WHY: &str = "The config field is in minutes; the Vogon spec says seconds but every caller passes minutes.";

    fn drive_after() -> String {
        DRIVE_BEFORE.replacen("time.Second", "time.Minute", 1)
    }

    fn make_drive_note() -> PlacedNote {
        PlacedNote {
            note: Note {
                id: "n1".into(),
                path: DRIVE_PATH.into(),
                side: "new".into(),
                start: 10,
                lines: vec!["\treturn time.Duration(cfg.JumpMinutes) * time.Minute".into()],
                changed: vec![0],
                text: MINUTES_WHY.into(),
            },
            at: 10,
            last: 10,
        }
    }

    fn make_drive_file_diff() -> FileDiff {
        FileDiff {
            path: DRIVE_PATH.into(),
            status: b'M',
            added: 1,
            deleted: 1,
            lines: vec![
                DiffLine { kind: b'@', old: 0, new: 0, text: "@@ -8,4 +8,4 @@".into() },
                DiffLine { kind: b' ', old: 8, new: 8, text: "".into() },
                DiffLine { kind: b' ', old: 9, new: 9, text: "func Jump(cfg Config) time.Duration {".into() },
                DiffLine { kind: b'-', old: 10, new: 0, text: "\treturn time.Duration(cfg.JumpMinutes) * time.Second".into() },
                DiffLine { kind: b'+', old: 0, new: 10, text: "\treturn time.Duration(cfg.JumpMinutes) * time.Minute".into() },
                DiffLine { kind: b' ', old: 11, new: 11, text: "}".into() },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn inline_diffs_show_notes_whose_lines_still_match() {
        let notes = vec![make_drive_note()];
        let dir = "/tmp/heart";
        let full_path = format!("{dir}/{DRIVE_PATH}");

        // Claude Edit diff
        let edit_in = serde_json::json!({
            "file_path": full_path,
            "old_string": "func Jump(cfg Config) time.Duration {\n\treturn time.Duration(cfg.JumpMinutes) * time.Second\n}",
            "new_string": "func Jump(cfg Config) time.Duration {\n\treturn time.Duration(cfg.JumpMinutes) * time.Minute\n}"
        });
        let drive: Vec<FileDiff> = sb_repo::diff::claude_edit_diff("Edit", &edit_in)
            .into_iter()
            .map(from_repo_file_diff)
            .collect();
        let (lines, spots, _) = inline_spots(&drive, &notes);
        assert_eq!(spots.len(), 1);
        assert_eq!(
            lines[spots[0].after as usize].text,
            "\treturn time.Duration(cfg.JumpMinutes) * time.Minute"
        );
        assert_eq!(lines[spots[0].after as usize].kind, b'+');

        // Claude structuredPatch where tabs become two spaces
        let patch_in = serde_json::json!({
            "filePath": full_path,
            "structuredPatch": [{
                "oldStart": 9, "oldLines": 4, "newStart": 9, "newLines": 4,
                "lines": [
                    " func Jump(cfg Config) time.Duration {",
                    "-  return time.Duration(cfg.JumpMinutes) * time.Second",
                    "+  return time.Duration(cfg.JumpMinutes) * time.Minute",
                    " }"
                ]
            }]
        });
        let patch: Vec<FileDiff> = sb_repo::diff::claude_patch_diff(&patch_in)
            .into_iter()
            .map(from_repo_file_diff)
            .collect();
        let (_, spots, _) = inline_spots(&patch, &notes);
        assert_eq!(spots.len(), 1, "tabs turned to spaces should still match");

        // Another file's edit must not show the note
        let fish = vec![FileDiff {
            path: format!("{dir}/src/babel/fish.go"),
            lines: vec![DiffLine {
                kind: b'+',
                text: "\treturn time.Duration(cfg.JumpMinutes) * time.Minute".into(),
                ..Default::default()
            }],
            ..Default::default()
        }];
        let (_, spots, _) = inline_spots(&fish, &notes);
        assert!(spots.is_empty(), "note showed on another file's edit");

        // Context-only line must not show the note
        let ctx_only = vec![FileDiff {
            path: full_path,
            lines: vec![DiffLine {
                kind: b' ',
                text: "\treturn time.Duration(cfg.JumpMinutes) * time.Minute".into(),
                ..Default::default()
            }],
            ..Default::default()
        }];
        let (_, spots, _) = inline_spots(&ctx_only, &notes);
        assert!(spots.is_empty(), "note showed on context-only edit");
    }

    #[test]
    fn an_inline_edit_that_only_adds_a_brace_does_not_show_the_note() {
        let note = PlacedNote {
            note: Note {
                id: "n1".into(),
                path: DRIVE_PATH.into(),
                side: "new".into(),
                start: 9,
                lines: vec![
                    "func Jump(cfg Config) time.Duration {".into(),
                    "\treturn time.Duration(cfg.JumpMinutes) * time.Minute".into(),
                    "}".into(),
                ],
                changed: vec![1],
                text: MINUTES_WHY.into(),
            },
            at: 9,
            last: 11,
        };
        let brace = vec![FileDiff {
            path: format!("/repo/{DRIVE_PATH}"),
            lines: vec![
                DiffLine { kind: b' ', new: 30, text: "func Towel() {".into(), ..Default::default() },
                DiffLine { kind: b'+', new: 31, text: "}".into(), ..Default::default() },
            ],
            ..Default::default()
        }];
        assert!(inline_spots(&brace, &[note.clone()]).1.is_empty());

        let blank = vec![FileDiff {
            path: format!("/repo/{DRIVE_PATH}"),
            lines: vec![
                DiffLine { kind: b' ', new: 9, text: "func Jump(cfg Config) time.Duration {".into(), ..Default::default() },
                DiffLine { kind: b'+', new: 10, text: "".into(), ..Default::default() },
            ],
            ..Default::default()
        }];
        assert!(inline_spots(&blank, &[note]).1.is_empty());
    }

    #[test]
    fn dismissing_and_hiding_notes_update_state_and_diff_view() {
        let tmp = tempfile::tempdir().unwrap();
        let state_path = tmp.path().join("state.json");
        let hub = Hub::new(BTreeMap::new(), state_path.to_str().unwrap());
        let note = make_drive_note();
        let a = Agent::new(
            Arc::downgrade(&hub),
            sb_core::Meta {
                id: "zaphod".into(),
                title: "Zaphod".into(),
                cwd: tmp.path().to_string_lossy().into(),
                notes: vec![note.note.clone()],
                ..Default::default()
            },
        );
        hub.mu.lock().agents.push(a.clone());
        hub.save();

        let chg = Changes {
            files: vec![make_drive_file_diff()],
            notes: vec![note],
            added: 1,
            deleted: 1,
            ..Default::default()
        };
        set_cached_changes(&hub, &a, chg);

        let view = View::new(None, hub.clone(), false);
        let host_node = panel();
        let pane = ChangesPane::new(ChangesHost {
            a: a.clone(),
            hub: hub.clone(),
            view: view.borrow().weak(),
            host_node: host_node.clone(),
            dismiss_note: Some({
                let a = a.clone();
                let hub = hub.clone();
                Rc::new(move |id| {
                    dismiss_note(&a, id);
                    let _ = &hub;
                })
            }),
            ..Default::default()
        });
        ChangesPane::build(&pane);
        host_node.add(pane.borrow().node.clone().unwrap());
        pane.borrow().dv.as_ref().unwrap().borrow_mut().measure = Some(Rc::new(|| (1200.0, 600.0)));
        // Wire dismiss callback to also re-render pane
        {
            let p_weak = Rc::downgrade(&pane);
            let a_c = a.clone();
            let hub_c = hub.clone();
            pane.borrow().dv.as_ref().unwrap().borrow_mut().on_dismiss = Some(Rc::new(move |id| {
                dismiss_note(&a_c, id);
                if let Some(p) = p_weak.upgrade() {
                    if let Some(c) = changes_of(&hub_c, &a_c) {
                        p.borrow_mut().c = c;
                    }
                    ChangesPane::render(&p);
                }
            }));
        }
        ChangesPane::render(&pane);

        // Before hiding: note is visible in diff view and inline_notes
        assert_eq!(pane.borrow().dv.as_ref().unwrap().borrow().spots.len(), 1);
        assert_eq!(inline_notes(&hub, &a, &[make_drive_file_diff()]).len(), 1);

        // Toggle hide
        ChangesPane::toggle_notes(&pane);
        assert_eq!(pane.borrow().dv.as_ref().unwrap().borrow().spots.len(), 0);
        assert_eq!(inline_notes(&hub, &a, &[make_drive_file_diff()]).len(), 0);
        let saved = std::fs::read_to_string(&state_path).unwrap();
        assert!(saved.contains("\"notesHidden\": true"), "saved: {saved}");
        assert_eq!(a.snapshot().meta.notes.len(), 1);

        // Toggle show again
        ChangesPane::toggle_notes(&pane);
        assert_eq!(pane.borrow().dv.as_ref().unwrap().borrow().spots.len(), 1);

        // Dismiss via click hit on card
        let dv = pane.borrow().dv.clone().unwrap();
        let (row_idx, card_left, x0) = {
            let d = dv.borrow();
            let row_idx = d.lines.iter().position(|l| l.kind == b'n').expect("note row");
            (row_idx, d.card_left(), d.cards[0].hits[0].x0)
        };
        DiffView::press(
            &dv,
            card_left + x0 + 8.0,
            (row_idx as f64) * DIFF_ROW_H + NOTE_CARD_GAP + 8.0,
        );
        assert!(a.snapshot().meta.notes.is_empty());
        assert_eq!(a.snapshot().meta.dismissed.len(), 1);
        assert!(!dv.borrow().lines.iter().any(|l| l.kind == b'n'));

        // Verify persisted across reload
        let again = Hub::new(BTreeMap::new(), state_path.to_str().unwrap());
        let loaded = again.agents();
        assert_eq!(loaded.len(), 1);
        assert!(loaded[0].snapshot().meta.notes.is_empty());
        assert_eq!(loaded[0].snapshot().meta.dismissed.len(), 1);
        let _ = drive_after();
    }

    #[test]
    fn a_deleted_note_leaves_the_cached_changes_at_once() {
        let hub = Hub::new(BTreeMap::new(), "");
        let note = make_drive_note();
        let a = Agent::new(
            Arc::downgrade(&hub),
            sb_core::Meta {
                id: "z2".into(),
                title: "Zaphod".into(),
                notes: vec![note.note.clone()],
                ..Default::default()
            },
        );
        set_cached_changes(
            &hub,
            &a,
            Changes {
                files: vec![make_drive_file_diff()],
                notes: vec![note],
                added: 1,
                deleted: 1,
                ..Default::default()
            },
        );
        assert_eq!(changes_of(&hub, &a).unwrap().notes.len(), 1);
        a.mu.lock().meta.notes.clear();
        assert!(changes_of(&hub, &a).unwrap().notes.is_empty());
        crate::changes_view::forget_changes(&a);
    }

    #[test]
    fn next_note_cycles_across_files_and_updates_focus() {
        let hub = Hub::new(BTreeMap::new(), "");
        let n1 = PlacedNote {
            note: Note {
                id: "n1".into(),
                path: "a.rs".into(),
                side: "new".into(),
                start: 1,
                lines: vec!["one".into()],
                changed: vec![0],
                text: "First note".into(),
            },
            at: 1,
            last: 1,
        };
        let n2 = PlacedNote {
            note: Note {
                id: "n2".into(),
                path: "b.rs".into(),
                side: "new".into(),
                start: 1,
                lines: vec!["two".into()],
                changed: vec![0],
                text: "Second note".into(),
            },
            at: 1,
            last: 1,
        };
        let a = Agent::new(
            Arc::downgrade(&hub),
            sb_core::Meta {
                id: "z3".into(),
                title: "Zaphod".into(),
                notes: vec![n1.note.clone(), n2.note.clone()],
                ..Default::default()
            },
        );
        let c = Changes {
            files: vec![
                FileDiff {
                    path: "a.rs".into(),
                    status: b'M',
                    added: 1,
                    lines: vec![
                        DiffLine { kind: b'@', text: "@@ -1 +1 @@".into(), ..Default::default() },
                        DiffLine { kind: b'+', new: 1, text: "one".into(), ..Default::default() },
                    ],
                    ..Default::default()
                },
                FileDiff {
                    path: "b.rs".into(),
                    status: b'M',
                    added: 1,
                    lines: vec![
                        DiffLine { kind: b'@', text: "@@ -1 +1 @@".into(), ..Default::default() },
                        DiffLine { kind: b'+', new: 1, text: "two".into(), ..Default::default() },
                    ],
                    ..Default::default()
                },
            ],
            notes: vec![n1, n2],
            added: 2,
            ..Default::default()
        };
        set_cached_changes(&hub, &a, c);
        let view = View::new(None, hub.clone(), false);
        let host_node = panel();
        let pane = ChangesPane::new(ChangesHost {
            a: a.clone(),
            hub: hub.clone(),
            view: view.borrow().weak(),
            host_node: host_node.clone(),
            ..Default::default()
        });
        ChangesPane::build(&pane);
        host_node.add(pane.borrow().node.clone().unwrap());
        pane.borrow().dv.as_ref().unwrap().borrow_mut().measure = Some(Rc::new(|| (1000.0, 500.0)));
        ChangesPane::render(&pane);

        ChangesPane::next_note(&pane, 1);
        assert_eq!(pane.borrow().sel, "a.rs");
        assert_eq!(pane.borrow().dv.as_ref().unwrap().borrow().focus, "n1");

        ChangesPane::next_note(&pane, 1);
        assert_eq!(pane.borrow().sel, "b.rs");
        assert_eq!(pane.borrow().dv.as_ref().unwrap().borrow().focus, "n2");

        // Wraps back to n1
        ChangesPane::next_note(&pane, 1);
        assert_eq!(pane.borrow().sel, "a.rs");
        assert_eq!(pane.borrow().dv.as_ref().unwrap().borrow().focus, "n1");

        // Reverse wraps to n2
        ChangesPane::next_note(&pane, -1);
        assert_eq!(pane.borrow().sel, "b.rs");
        assert_eq!(pane.borrow().dv.as_ref().unwrap().borrow().focus, "n2");
        crate::changes_view::forget_changes(&a);
    }
}
