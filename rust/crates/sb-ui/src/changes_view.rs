//! Port of changes_view.go: the Changes chip & slide-over diff browser, file list with
//! generated/large-change badges, per-session changes cache, and submodules for the UI
//! portions of `finish.go`, `cleanup.go`, `archive.go`, and `overlap.go`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use caution::{dock_panel, glass, hstack, label, panel, px, rich_text, scroll, vstack, Align, Dock, Node, Span, A};
use parking_lot::Mutex;
use sb_core::{Agent, DiffLine, FileDiff, Hub, Meta};

use crate::diffview::{diff_stat, DiffView, DiffViewRef, RowAction};
use crate::icons::{IC_BACK, IC_BRANCH, IC_PLUS, IC_RETRY};
use crate::measure::{icon, icon_button, text_w};
use crate::notes_view::{note_badge_w, note_spans, note_spans_w, notes_in, place_notes, PlacedNote};
use crate::view::{clip, fill, View, MOD_LABEL, SHIFT_LABEL};

pub mod archive;
pub mod cleanup;
pub mod finish;
pub mod overlap;

pub const CHANGES_LIST_W: f64 = 300.0;
pub const CHANGES_TOP_H: f64 = 56.0;
pub const CHANGES_FILE_H: f64 = 34.0;
pub const CHANGES_LIST_MAX: usize = 500;
pub const CHIP_LABEL: &str = "Changes";
pub const LARGE_CHANGE: i64 = 1000;
pub const PATCH_CAP: usize = 32 << 20;

use crate::rail::sidebar_width;

/// Port of Go `changes` (changes.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub on: String,
    pub stale: bool,
    pub files: Vec<FileDiff>,
    pub top: String,
    pub base: String,
    pub from: String,
    pub tree: String,
    pub notes: Vec<PlacedNote>,
    pub added: i64,
    pub deleted: i64,
    pub no_git: bool,
    pub err: String,
    pub took: Duration,
}

/// Converts an `sb_repo::diff::FileDiff` into `sb_core::FileDiff`.
pub fn from_repo_file_diff(f: sb_repo::diff::FileDiff) -> FileDiff {
    let map_line = |l: sb_repo::diff::DiffLine| DiffLine {
        kind: l.kind,
        old: l.old as i64,
        new: l.new as i64,
        text: l.text,
    };
    FileDiff {
        path: f.path,
        old_path: f.old_path,
        status: f.status,
        added: f.added as i64,
        deleted: f.deleted as i64,
        binary: f.binary,
        too_large: f.too_large,
        more: f.more as i64,
        lines: f.lines.into_iter().map(map_line).collect(),
        changed: f.changed.into_iter().map(map_line).collect(),
    }
}

/// Port of Go `sameChanges(a, b)`.
pub fn same_changes(a: &Changes, b: &Changes) -> bool {
    let mut a = a.clone();
    let mut b = b.clone();
    a.took = Duration::ZERO;
    b.took = Duration::ZERO;
    a == b
}

// ---------------------------------------------------------------- Changes cache (changes.go)

#[derive(Default)]
struct ChangeState {
    c: Changes,
    have: bool,
    busy: bool,
}

fn change_store() -> &'static Mutex<HashMap<u64, ChangeState>> {
    static STORE: OnceLock<Mutex<HashMap<u64, ChangeState>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Computes the git diff and placed notes for `a` synchronously using `sb_repo`.
pub fn compute_changes_for(a: &Arc<Agent>) -> Changes {
    let snap = a.snapshot();
    let m = &snap.meta;
    if m.cwd.is_empty() {
        return Changes {
            no_git: true,
            ..Default::default()
        };
    }
    let direct = sb_repo::Direct::default();
    let patch = match direct.changes(&m.cwd, &m.checkpoints, PATCH_CAP) {
        Ok(p) => p,
        Err(e) => {
            return Changes {
                on: m.host.clone(),
                err: e.to_string(),
                ..Default::default()
            };
        }
    };
    if patch.no_git {
        return Changes {
            no_git: true,
            ..Default::default()
        };
    }
    if patch.from.is_empty() {
        return Changes {
            on: m.host.clone(),
            top: patch.top,
            ..Default::default()
        };
    }
    let text = String::from_utf8_lossy(&patch.text);
    let mut files: Vec<FileDiff> = sb_repo::diff::parse_patch(&text, sb_repo::diff::DiffLimits::default())
        .into_iter()
        .map(from_repo_file_diff)
        .collect();
    if patch.cut {
        if let Some(last) = files.last_mut() {
            last.too_large = true;
        }
    }
    let added = files.iter().map(|f| f.added).sum();
    let deleted = files.iter().map(|f| f.deleted).sum();
    let mut c = Changes {
        on: m.host.clone(),
        stale: false,
        files,
        top: patch.top,
        base: patch.base,
        from: patch.from,
        tree: patch.tree,
        notes: Vec::new(),
        added,
        deleted,
        no_git: false,
        err: String::new(),
        took: Duration::from_nanos(patch.took),
    };
    let (placed, _) = place_notes(&m.notes, &c);
    c.notes = placed;
    c
}

/// Port of Go `(h *Hub) changesOf(a)`: returns cached changes filtered against live `Meta.notes`.
pub fn changes_of(_hub: &Arc<Hub>, a: &Arc<Agent>) -> Option<Changes> {
    let st = change_store().lock();
    let entry = st.get(&a.uid)?;
    if !entry.have {
        return None;
    }
    let mut c = entry.c.clone();
    drop(st);
    let live: HashSet<String> = a
        .snapshot()
        .meta
        .notes
        .into_iter()
        .map(|n| n.id)
        .collect();
    c.notes.retain(|pn| live.contains(&pn.note.id));
    Some(c)
}

/// Inserts a computed `Changes` snapshot into the cache (used by refresh and tests).
pub fn set_cached_changes(_hub: &Arc<Hub>, a: &Arc<Agent>, c: Changes) {
    let mut st = change_store().lock();
    st.insert(
        a.uid,
        ChangeState {
            c,
            have: true,
            busy: false,
        },
    );
}

/// Port of Go `(h *Hub) forgetChanges(a)`.
pub fn forget_changes(a: &Arc<Agent>) {
    change_store().lock().remove(&a.uid);
}

/// Port of Go `(h *Hub) ensureChanges(a)`.
pub fn ensure_changes(hub: &Arc<Hub>, a: &Arc<Agent>, on_ready: Option<Box<dyn FnOnce() + Send>>) {
    let already = change_store()
        .lock()
        .get(&a.uid)
        .is_some_and(|s| s.have || s.busy);
    if !already {
        refresh_changes(hub, a, on_ready);
    }
}

/// Port of Go `(h *Hub) refreshChanges(a)`.
pub fn refresh_changes(hub: &Arc<Hub>, a: &Arc<Agent>, on_ready: Option<Box<dyn FnOnce() + Send>>) {
    {
        let mut st = change_store().lock();
        let entry = st.entry(a.uid).or_default();
        if entry.busy {
            return;
        }
        entry.busy = true;
    }
    let hub = hub.clone();
    let a = a.clone();
    std::thread::spawn(move || {
        let c = compute_changes_for(&a);
        {
            let mut st = change_store().lock();
            st.insert(
                a.uid,
                ChangeState {
                    c,
                    have: true,
                    busy: false,
                },
            );
        }
        hub.notify(&a);
        if let Some(cb) = on_ready {
            cb();
        }
    });
}

// ---------------------------------------------------------------- ChangesPane

/// Host callbacks connecting `ChangesPane` to `FocusView` without circular dependencies.
pub struct ChangesHost {
    pub a: Arc<Agent>,
    pub hub: Arc<Hub>,
    pub view: Weak<RefCell<View>>,
    pub host_node: Node,
    pub fit_head: Option<Rc<dyn Fn()>>,
    pub close_term: Option<Rc<dyn Fn()>>,
    pub dismiss_note: Option<Rc<dyn Fn(&str)>>,
    pub open_link: Option<Rc<dyn Fn(&str)>>,
    pub stage_session: Option<Rc<dyn Fn()>>,
    pub hunk_actions: Option<Rc<dyn Fn(&FileDiff, usize) -> Vec<RowAction>>>,
    pub on_selected: Option<Rc<dyn Fn(&str, Vec<DiffLine>)>>,
}

impl Default for ChangesHost {
    fn default() -> Self {
        let hub = Hub::new(Default::default(), "");
        let a = hub.dispatcher.clone();
        Self {
            a,
            hub,
            view: Weak::new(),
            host_node: panel(),
            fit_head: None,
            close_term: None,
            dismiss_note: None,
            open_link: None,
            stage_session: None,
            hunk_actions: None,
            on_selected: None,
        }
    }
}

pub type ChangesPaneRef = Rc<RefCell<ChangesPane>>;

/// Port of Go `changesPane` (changes_view.go).
pub struct ChangesPane {
    #[allow(dead_code)]
    pub(crate) me: Weak<RefCell<ChangesPane>>,
    pub host: ChangesHost,
    pub chip: Node,
    pub chip_stat: Node,
    pub node: Option<Node>,
    pub sum: Option<Node>,
    pub list: Option<Node>,
    pub file_head: Option<Node>,
    pub diff_area: Option<Node>,
    pub msg: Option<Node>,
    pub dv: Option<DiffViewRef>,
    pub c: Changes,
    pub have: bool,
    pub sel: String,
    pub want: String,
    pub rows: HashMap<String, Node>,
    pub notes_btn: Option<Node>,
    pub sel_bar: Option<Node>,
    pub titles: Option<Node>,
}

impl ChangesPane {
    /// Port of Go `newChangesPane(f)`.
    pub fn new(host: ChangesHost) -> ChangesPaneRef {
        let is_disp = Arc::ptr_eq(&host.a, &host.hub.dispatcher);
        let pane = Rc::new_cyclic(|me| {
            let chip_stat = rich_text(Vec::<Span>::new()).font_size(11.0).w(0.0);
            let chip = panel()
                .h(28.0)
                .w(0.0)
                .clips()
                .radius(7.0)
                .bg("$panelAlt")
                .border("$edgeSoft", 1.0);
            if !is_disp {
                let w_me = me.clone();
                chip.kids([
                    hstack()
                        .gap(6.0)
                        .align(Align::Center)
                        .anchor(A {
                            left: px(9.0),
                            center_y: px(0.0),
                            ..A::default()
                        })
                        .kids([
                            icon(IC_BRANCH, 13.0, "$inkDim"),
                            label(CHIP_LABEL)
                                .font_size(12.0)
                                .weight(550)
                                .color("$inkDim"),
                            chip_stat.clone(),
                        ]),
                    glass()
                        .hover_fill("$hover")
                        .anchor(fill())
                        .tip(format!(
                            "What this session changed in its folder ({SHIFT_LABEL}{MOD_LABEL}C)"
                        ))
                        .on_pick(move |_, _, _| {
                            if let Some(p) = w_me.upgrade() {
                                ChangesPane::toggle(&p);
                            }
                        }),
                ]);
            }
            let cached = if is_disp {
                None
            } else {
                changes_of(&host.hub, &host.a)
            };
            let (c, have) = match cached {
                Some(c) => (c, true),
                None => (Changes::default(), false),
            };
            RefCell::new(ChangesPane {
                me: me.clone(),
                host,
                chip,
                chip_stat,
                node: None,
                sum: None,
                list: None,
                file_head: None,
                diff_area: None,
                msg: None,
                dv: None,
                c,
                have,
                sel: String::new(),
                want: String::new(),
                rows: HashMap::new(),
                notes_btn: None,
                sel_bar: None,
                titles: None,
            })
        });
        if !is_disp {
            pane.borrow().draw_chip();
        }
        pane
    }

    /// Port of Go `(p *changesPane) drawChip()`.
    pub fn draw_chip(&self) {
        if Arc::ptr_eq(&self.host.a, &self.host.hub.dispatcher)
            || !self.have
            || !self.c.err.is_empty()
        {
            return;
        }
        if self.c.no_git || self.c.files.is_empty() {
            self.chip.w(0.0);
            if let Some(fit) = &self.host.fit_head {
                fit();
            }
            return;
        }
        let mut spans = Vec::new();
        let mut stat_w = 0.0;
        if self.c.added > 0 || self.c.deleted > 0 {
            spans = stat_spans(self.c.added, self.c.deleted);
            spans.extend(note_spans(self.c.notes.len()));
            stat_w = text_w(&diff_stat(self.c.added, self.c.deleted), 11.0, true)
                + note_spans_w(self.c.notes.len(), 11.0)
                + 8.0;
        }
        self.chip_stat.set_spans(spans).w(stat_w);
        self.chip
            .w(text_w(CHIP_LABEL, 12.0, false) + 40.0 + stat_w);
        if let Some(fit) = &self.host.fit_head {
            fit();
        }
    }

    /// Port of Go `(p *changesPane) isOpen()`.
    pub fn is_open(&self) -> bool {
        self.node.as_ref().is_some_and(|n| n.parent().is_some())
    }

    /// Port of Go `(p *changesPane) toggle()`.
    pub fn toggle(pane: &ChangesPaneRef) {
        let is_disp = {
            let p = pane.borrow();
            Arc::ptr_eq(&p.host.a, &p.host.hub.dispatcher)
        };
        if is_disp {
            return;
        }
        if pane.borrow().is_open() {
            pane.borrow_mut().close();
        } else {
            ChangesPane::open(pane);
        }
    }

    /// Port of Go `(p *changesPane) openAt(path)`.
    pub fn open_at(pane: &ChangesPaneRef, path: &str) {
        pane.borrow_mut().want = path.to_string();
        if pane.borrow().is_open() {
            ChangesPane::render(pane);
        } else {
            ChangesPane::open(pane);
        }
    }

    /// Port of Go `(p *changesPane) close()`.
    pub fn close(&mut self) {
        self.want.clear();
        if let Some(n) = &self.node {
            n.remove();
        }
    }

    /// Port of Go `(p *changesPane) open()`.
    pub fn open(pane: &ChangesPaneRef) {
        if pane.borrow().node.is_none() {
            ChangesPane::build(pane);
        }
        let close_term = pane.borrow().host.close_term.clone();
        if let Some(ct) = close_term {
            ct();
        }
        {
            let mut p = pane.borrow_mut();
            if let Some(n) = p.node.clone() {
                p.host.host_node.add(n);
            }
            if let Some(c) = changes_of(&p.host.hub, &p.host.a) {
                p.c = c;
                p.have = true;
            }
        }
        ChangesPane::render(pane);
        let (hub, a, view) = {
            let p = pane.borrow();
            (p.host.hub.clone(), p.host.a.clone(), p.host.view.clone())
        };
        let pinned = view.upgrade().and_then(|v| v.borrow().pinned());
        let a_cb = a.clone();
        let on_ready = pinned.map(|pv| {
            Box::new(move || {
                pv.update(move |v| v.borrow_mut().changes_ready(&a_cb));
            }) as Box<dyn FnOnce() + Send>
        });
        refresh_changes(&hub, &a, on_ready);
    }

    /// Port of Go `(p *changesPane) build()`.
    pub fn build(pane: &ChangesPaneRef) {
        let weak = Rc::downgrade(pane);
        let mut p = pane.borrow_mut();
        let notes_btn = panel().h(28.0).w(0.0);
        let sum = label("").font_size(12.0).color("$inkFaint");
        let title_str = format!("Changes · {}", clip(&p.host.a.snapshot().meta.title, 40));
        let titles = vstack()
            .gap(3.0)
            .clips()
            .anchor(A {
                left: px(58.0),
                right: px(160.0),
                center_y: px(0.0),
                ..A::default()
            })
            .kids([label(title_str).font_size(15.0).weight(650), sum.clone()]);

        let w_close = weak.clone();
        let hub_retry = p.host.hub.clone();
        let a_retry = p.host.a.clone();
        let view_retry = p.host.view.clone();
        let top = panel()
            .dock(Dock::Top)
            .h(CHANGES_TOP_H)
            .bg("$titlebar")
            .kids([
                hstack()
                    .gap(8.0)
                    .align(Align::Center)
                    .anchor(A {
                        left: px(14.0),
                        center_y: px(0.0),
                        ..A::default()
                    })
                    .kids([icon_button(
                        IC_BACK,
                        "Back to the conversation (Esc)",
                        move || {
                            if let Some(p) = w_close.upgrade() {
                                p.borrow_mut().close();
                            }
                        },
                    )]),
                titles.clone(),
                hstack()
                    .gap(8.0)
                    .align(Align::Center)
                    .anchor(A {
                        right: px(14.0),
                        center_y: px(0.0),
                        ..A::default()
                    })
                    .kids([
                        notes_btn.clone(),
                        p.stage_btn(),
                        icon_button(IC_RETRY, "Check again", move || {
                            let pinned = view_retry.upgrade().and_then(|v| v.borrow().pinned());
                            let a_cb = a_retry.clone();
                            let on_ready = pinned.map(|pv| {
                                Box::new(move || {
                                    pv.update(move |v| v.borrow_mut().changes_ready(&a_cb));
                                }) as Box<dyn FnOnce() + Send>
                            });
                            refresh_changes(&hub_retry, &a_retry, on_ready);
                        }),
                    ]),
            ]);

        let list = vstack()
            .gap(1.0)
            .pad(6.0)
            .align(Align::Stretch)
            .anchor(A {
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                ..A::default()
            });
        let file_head = panel().dock(Dock::Top).h(CHANGES_FILE_H).bg("$panel");

        let dv = DiffView::new();
        {
            let mut d = dv.borrow_mut();
            let view_m = p.host.view.clone();
            d.measure = Some(Rc::new(move || diff_size_for_view(&view_m)));
            d.on_dismiss = p.host.dismiss_note.clone();
            d.on_link = p.host.open_link.clone();
            let w_tick = weak.clone();
            d.on_tick = Some(Rc::new(move |id| {
                if let Some(p) = w_tick.upgrade() {
                    let sel = p.borrow().sel.clone();
                    ChangesPane::go_to_note(
                        &p,
                        crate::notes_view::NoteRef {
                            path: sel,
                            id: id.to_string(),
                        },
                    );
                }
            }));
            if let Some(ha) = p.host.hunk_actions.clone() {
                let w_act = weak.clone();
                d.actions = Some(Rc::new(move |src| {
                    let Some(p) = w_act.upgrade() else {
                        return Vec::new();
                    };
                    let p = p.borrow();
                    let Some(fi) = p.find(&p.sel) else {
                        return Vec::new();
                    };
                    ha(&p.c.files[fi], src)
                }));
            }
            if let Some(on_sel) = p.host.on_selected.clone() {
                let w_sel = weak.clone();
                d.on_select = Some(Rc::new(move |lines| {
                    if let Some(p) = w_sel.upgrade() {
                        let sel = p.borrow().sel.clone();
                        on_sel(&sel, lines);
                    }
                }));
            }
        }

        let sel_bar = panel()
            .h(48.0)
            .w(0.0)
            .radius(8.0)
            .bg("$panel")
            .border("$edgeSoft", 1.0)
            .anchor(A {
                right: px(18.0),
                bottom: px(16.0),
                ..A::default()
            });
        let msg = label("")
            .font_size(13.0)
            .color("$inkDim")
            .wrap()
            .anchor(A {
                left: px(28.0),
                right: px(28.0),
                top: px(28.0),
                ..A::default()
            });
        let diff_area = panel().bg("$codeBg");
        let right = dock_panel().kids([
            file_head.clone(),
            panel().dock(Dock::Top).h(1.0).bg("$edgeSoft"),
            diff_area.clone(),
        ]);
        let node = panel().bg("$bg").anchor(fill()).kids([dock_panel()
            .anchor(fill())
            .kids([
                top,
                panel().dock(Dock::Top).h(1.0).bg("$edgeSoft"),
                panel()
                    .dock(Dock::Left)
                    .w(CHANGES_LIST_W)
                    .bg("$panelAlt")
                    .kids([scroll().no_fade().anchor(fill()).kids([list.clone()])]),
                panel().dock(Dock::Left).w(1.0).bg("$edgeSoft"),
                right,
            ])]);

        p.notes_btn = Some(notes_btn);
        p.sum = Some(sum);
        p.titles = Some(titles);
        p.list = Some(list);
        p.file_head = Some(file_head);
        p.dv = Some(dv);
        p.sel_bar = Some(sel_bar);
        p.msg = Some(msg);
        p.diff_area = Some(diff_area);
        p.node = Some(node);
    }

    fn stage_btn(&self) -> Node {
        if !can_stage(&self.host.a.snapshot().meta) {
            return panel().w(0.0).h(0.0);
        }
        let cb = self.host.stage_session.clone();
        icon_button(
            IC_PLUS,
            "Stage this session's changes. Other sessions' changes in the same files stay unstaged.",
            move || {
                if let Some(cb) = &cb {
                    cb();
                }
            },
        )
    }

    /// Port of Go `(p *changesPane) diffSize()`.
    pub fn diff_size(&self) -> (f64, f64) {
        diff_size_for_view(&self.host.view)
    }

    /// Port of Go `(p *changesPane) show(c)`.
    pub fn show(pane: &ChangesPaneRef, c: Changes) {
        {
            let mut p = pane.borrow_mut();
            if p.have && same_changes(&p.c, &c) {
                return;
            }
            p.c = c;
            p.have = true;
            p.draw_chip();
        }
        if pane.borrow().is_open() {
            ChangesPane::render(pane);
        }
    }

    /// Port of Go `(p *changesPane) render()`.
    pub fn render(pane: &ChangesPaneRef) {
        let weak = Rc::downgrade(pane);
        let pick_path = {
            let mut p = pane.borrow_mut();
            p.draw_notes_button(weak.clone());
            if let Some(list) = &p.list {
                list.clear();
            }
            p.rows.clear();
            if let Some(fh) = &p.file_head {
                fh.clear();
                fh.h(0.0);
            }
            if !p.have {
                if let Some(sum) = &p.sum {
                    sum.set_text("Reading the folder…");
                }
                p.message("");
                return;
            }
            if p.c.no_git {
                if let Some(sum) = &p.sum {
                    sum.set_text("Not a git repository");
                }
                p.message("This folder is not in a git repository, so Switchboard can't track what the session changed here.");
                return;
            }
            if !p.c.err.is_empty() {
                if let Some(sum) = &p.sum {
                    sum.set_text("Couldn't read the changes");
                }
                let err = p.c.err.clone();
                p.message(&err);
                return;
            }
            if p.c.files.is_empty() {
                if let Some(sum) = &p.sum {
                    sum.set_text("Since the session started");
                }
                p.message("No changes in this folder since the session started.");
                return;
            }
            let files_word = if p.c.files.len() == 1 { "file" } else { "files" };
            let mut sum_str = format!(
                "Since the session started · {} {files_word} · {}",
                p.c.files.len(),
                diff_stat(p.c.added, p.c.deleted)
            );
            if p.c.stale {
                sum_str.push_str(&format!(" · as of before {} went offline", p.c.on));
            }
            if let Some(sum) = &p.sum {
                sum.set_text(sum_str);
            }
            let total_files = p.c.files.len();
            let list = p.list.clone();
            let files_clone: Vec<FileDiff> = p.c.files.iter().take(CHANGES_LIST_MAX).cloned().collect();
            for fd in &files_clone {
                let row = p.file_row(weak.clone(), fd);
                if let Some(list) = &list {
                    list.add(row);
                }
            }
            if total_files > CHANGES_LIST_MAX {
                if let Some(list) = &list {
                    list.add(
                        label(format!("{} more files", total_files - CHANGES_LIST_MAX))
                            .font_size(12.0)
                            .color("$inkFaint"),
                    );
                }
            }
            let want = p.want.clone();
            if let Some(i) = p.find_tail(&want) {
                p.sel = p.c.files[i].path.clone();
                p.want.clear();
            }
            let sel = if p.find(&p.sel).is_some() {
                p.sel.clone()
            } else {
                p.c.files[0].path.clone()
            };
            sel
        };
        ChangesPane::pick(pane, &pick_path);
    }

    /// Port of Go `(p *changesPane) step(d)`.
    pub fn step(pane: &ChangesPaneRef, d: i32) {
        let next_path = {
            let p = pane.borrow();
            let Some(i) = p.find(&p.sel) else {
                return;
            };
            let n = p.c.files.len().min(CHANGES_LIST_MAX);
            if n == 0 {
                return;
            }
            let next = (i as isize + d as isize).clamp(0, n as isize - 1) as usize;
            if next == i {
                return;
            }
            p.c.files[next].path.clone()
        };
        ChangesPane::pick(pane, &next_path);
        if let Some(row) = pane.borrow().rows.get(&next_path).cloned() {
            row.reveal();
        }
    }

    /// Port of Go `(p *changesPane) find(path)`.
    pub fn find(&self, path: &str) -> Option<usize> {
        self.c.files.iter().position(|fd| fd.path == path)
    }

    /// Port of Go `(p *changesPane) findTail(abs)`.
    pub fn find_tail(&self, abs: &str) -> Option<usize> {
        if abs.is_empty() {
            return None;
        }
        self.c
            .files
            .iter()
            .position(|fd| abs == fd.path || abs.ends_with(&format!("/{}", fd.path)))
    }

    fn file_row(&mut self, weak: Weak<RefCell<ChangesPane>>, fd: &FileDiff) -> Node {
        let (word, tok) = status_info(fd.status);
        let (dir, base) = split_slash(&fd.path);
        let stat_w = stat_width(fd);
        let notes = notes_in(&self.c.notes, &fd.path);
        let mut right = 8.0;
        if notes > 0 {
            right += note_badge_w(notes) + 6.0;
        }
        let path_owned = fd.path.clone();
        let w_pick = weak.clone();
        let row = panel().h(30.0).radius(6.0).tip(&fd.path).kids([
            label(&word[..1])
                .font_size(11.0)
                .weight(700)
                .mono()
                .color(tok)
                .anchor(A {
                    left: px(8.0),
                    center_y: px(0.0),
                    ..A::default()
                }),
            hstack()
                .gap(6.0)
                .align(Align::Center)
                .clips()
                .anchor(A {
                    left: px(26.0),
                    right: px(right + stat_w + 6.0),
                    center_y: px(0.0),
                    ..A::default()
                })
                .kids([
                    label(base).font_size(12.0).weight(600),
                    label(dir)
                        .font_size(11.0)
                        .color("$inkFaint")
                        .clips()
                        .fill(1.0),
                ]),
            stat_node(fd)
                .anchor(A {
                    right: px(right),
                    center_y: px(0.0),
                    ..A::default()
                })
                .w(stat_w),
            glass()
                .hover_fill("$hover")
                .anchor(fill())
                .on_pick(move |_, _, _| {
                    if let Some(p) = w_pick.upgrade() {
                        ChangesPane::pick(&p, &path_owned);
                    }
                }),
            self.note_badge(weak, &fd.path, notes).anchor(A {
                right: px(8.0),
                center_y: px(0.0),
                ..A::default()
            }),
        ]);
        self.rows.insert(fd.path.clone(), row.clone());
        row
    }

    /// Port of Go `(p *changesPane) pick(path)`.
    pub fn pick(pane: &ChangesPaneRef, path: &str) {
        let weak = Rc::downgrade(pane);
        let (dv_update, on_sel_cb) = {
            let mut p = pane.borrow_mut();
            let Some(i) = p.find(path) else {
                return;
            };
            if let Some(old) = p.rows.get(&p.sel) {
                old.bg("");
            }
            let (same, top, focus) = if let Some(dv) = &p.dv {
                let d = dv.borrow();
                (
                    p.sel == path && d.node.parent().is_some(),
                    d.top,
                    d.focus.clone(),
                )
            } else {
                (false, 0.0, String::new())
            };
            p.sel = path.to_string();
            if let Some(row) = p.rows.get(path) {
                row.bg("$control");
            }
            let fd = p.c.files[i].clone();
            let (word, tok) = status_info(fd.status);
            let title = if fd.status == b'R' && !fd.old_path.is_empty() {
                format!("{} → {}", fd.old_path, fd.path)
            } else {
                fd.path.clone()
            };
            let badge = p.note_badge(weak.clone(), &fd.path, notes_in(&p.c.notes, &fd.path));
            if let Some(fh) = &p.file_head {
                fh.clear();
                fh.h(CHANGES_FILE_H).kids([hstack()
                    .gap(10.0)
                    .align(Align::Center)
                    .anchor(A {
                        left: px(14.0),
                        right: px(14.0),
                        center_y: px(0.0),
                        ..A::default()
                    })
                    .kids([
                        label(word).font_size(11.0).weight(650).color(tok),
                        label(&title).font_size(12.0).mono().clips().fill(1.0),
                        stat_node(&fd).w(stat_width(&fd)),
                        badge,
                    ])]);
            }
            let mut clear_sel = false;
            let mut dv_update = None;
            if fd.binary {
                p.message("Binary file, not shown.");
            } else if fd.too_large {
                p.message("This diff is too large to show here. Open the file in your editor.");
            } else if fd.lines.is_empty() && fd.status == b'R' {
                p.message("Renamed without changes.");
            } else if fd.lines.is_empty() {
                p.message("No line changes. Only the file's mode changed, or it is empty.");
            } else {
                let foot = if fd.more > 0 {
                    format!(
                        "{} more lines not shown. Open the file in your editor to see the rest.",
                        fd.more
                    )
                } else {
                    String::new()
                };
                if let (Some(diff_area), Some(dv), Some(sel_bar)) =
                    (&p.diff_area, &p.dv, &p.sel_bar)
                {
                    diff_area.clear();
                    diff_area.kids([dv.borrow().node.anchor(fill()), sel_bar.clone()]);
                    clear_sel = true;
                    let spots = p.spots(&fd);
                    dv_update = Some((dv.clone(), fd.lines.clone(), foot, spots, same, top, focus));
                }
            }
            p.draw_notes_button(weak);
            let on_sel_cb = if clear_sel {
                p.host.on_selected.clone().map(|cb| (cb, p.sel.clone()))
            } else {
                None
            };
            (dv_update, on_sel_cb)
        };
        if let Some((dv, lines, foot, spots, same, top, focus)) = dv_update {
            let mut d = dv.borrow_mut();
            d.set_lines(lines, foot);
            d.set_notes(spots);
            if same {
                d.top = top;
                d.focus = focus;
                d.bind();
            }
        }
        if let Some((cb, sel)) = on_sel_cb {
            cb(&sel, Vec::new());
        }
    }

    /// Port of Go `(p *changesPane) message(text)`.
    pub fn message(&self, text: &str) {
        if let Some(diff_area) = &self.diff_area {
            diff_area.clear();
            if !text.is_empty() {
                if let Some(msg) = &self.msg {
                    diff_area.add(msg.set_text(text));
                }
            }
        }
    }
}

fn diff_size_for_view(view: &Weak<RefCell<View>>) -> (f64, f64) {
    let Some(v) = view.upgrade() else {
        return (800.0, 500.0);
    };
    let Ok(v) = v.try_borrow() else {
        return (800.0, 500.0);
    };
    let (w, h) = v
        .s
        .as_ref()
        .map(|s| s.viewport())
        .unwrap_or((1280.0, 800.0));
    let head = v
        .header
        .as_ref()
        .and_then(|n| n.prop_f64("height"))
        .unwrap_or(0.0);
    let bar = v
        .ui_bar
        .as_ref()
        .and_then(|n| n.prop_f64("height"))
        .unwrap_or(0.0);
    (
        w - sidebar_width(v.set.sidebar_w as f64) - CHANGES_LIST_W - 2.0,
        h - head - bar - 1.0 - CHANGES_TOP_H - 1.0 - CHANGES_FILE_H - 1.0,
    )
}

/// Port of Go `statSpans(added, deleted)`.
pub fn stat_spans(added: i64, deleted: i64) -> Vec<Span> {
    vec![
        Span::new(format!("+{added}")).mono().color("$diffAdd"),
        Span::new(format!(" −{deleted}")).mono().color("$diffDel"),
    ]
}

/// Port of Go `statusInfo(s)`.
pub fn status_info(s: u8) -> (&'static str, &'static str) {
    match s {
        b'A' => ("Added", "$diffAdd"),
        b'D' => ("Deleted", "$diffDel"),
        b'R' => ("Renamed", "$stNeed"),
        _ => ("Modified", "$accent"),
    }
}

fn split_slash(p: &str) -> (&str, &str) {
    match p.rfind('/') {
        Some(i) => (&p[..=i], &p[i + 1..]),
        None => ("", p),
    }
}

fn is_generated_name(base: &str) -> bool {
    matches!(
        base,
        "go.sum"
            | "package-lock.json"
            | "yarn.lock"
            | "pnpm-lock.yaml"
            | "Cargo.lock"
            | "poetry.lock"
            | "Gemfile.lock"
            | "composer.lock"
            | "uv.lock"
            | "bun.lockb"
    )
}

/// Port of Go `fileFlag(fd)`.
pub fn file_flag(fd: &FileDiff) -> &'static str {
    let (_, base) = split_slash(&fd.path);
    if is_generated_name(base)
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
        "generated"
    } else if fd.too_large || fd.added + fd.deleted >= LARGE_CHANGE {
        "large change"
    } else {
        ""
    }
}

/// Port of Go `flagSpans(fd)`.
pub fn flag_spans(fd: &FileDiff) -> Vec<Span> {
    let f = file_flag(fd);
    if f.is_empty() {
        Vec::new()
    } else {
        vec![Span::new(f).color("$stNeed"), Span::new("  ")]
    }
}

/// Port of Go `(p *changesPane) statWidth(fd)`.
pub fn stat_width(fd: &FileDiff) -> f64 {
    let mut n = 0.0;
    let f = file_flag(fd);
    if !f.is_empty() {
        n += text_w(&format!("{f}  "), 11.0, false);
    }
    if fd.binary {
        text_w("binary", 11.0, true) + n + 4.0
    } else {
        text_w(&diff_stat(fd.added, fd.deleted), 11.0, true) + n + 4.0
    }
}

/// Port of Go `(p *changesPane) statNode(fd)`.
pub fn stat_node(fd: &FileDiff) -> Node {
    let mut spans = flag_spans(fd);
    if fd.binary {
        spans.push(Span::new("binary").mono().color("$inkFaint"));
    } else {
        spans.extend(stat_spans(fd.added, fd.deleted));
    }
    rich_text(spans).font_size(11.0)
}

/// Port of Go `changeTag()`.
pub fn change_tag() -> Node {
    rich_text(Vec::<Span>::new()).font_size(11.0).w(0.0)
}

/// Port of Go `(t *tile) showChanges(c, ok)` applied to a tile's diff tag node.
pub fn show_tile_changes(diff_node: &Node, c: Option<&Changes>) {
    let Some(c) = c else {
        diff_node.set_spans(Vec::<Span>::new()).w(0.0);
        return;
    };
    if c.no_git || !c.err.is_empty() || c.added + c.deleted == 0 {
        diff_node.set_spans(Vec::<Span>::new()).w(0.0);
        return;
    }
    diff_node
        .set_spans(stat_spans(c.added, c.deleted))
        .w(text_w(&diff_stat(c.added, c.deleted), 11.0, true) + 4.0);
}

/// Port of Go `canStage(m)` (stage.go).
pub fn can_stage(m: &Meta) -> bool {
    !m.repo.is_empty() && m.worktree.is_empty() && m.cloud.is_none()
}

impl View {
    /// Port of Go `(v *View) changesReady(a)`.
    pub fn changes_ready(&mut self, a: &Arc<Agent>) {
        let Some(c) = changes_of(&self.hub, a) else {
            return;
        };
        if let Some(t) = self.tiles.get::<crate::tile::Tile>(&a.uid) {
            t.borrow()
                .show_changes(c.added, c.deleted, !c.no_git && c.err.is_empty());
        }
        let pane = self
            .focus
            .get::<crate::focus::FocusView>()
            .and_then(|fv| fv.borrow().chg.clone())
            .or_else(|| self.focus.get::<ChangesPane>());
        if let Some(pane) = pane {
            if Arc::ptr_eq(&pane.borrow().host.a, a) {
                ChangesPane::show(&pane, c);
            }
        }
    }

    /// Port of Go `(v *View) toggleChanges()`.
    pub fn toggle_changes(&mut self) {
        if self.focus.is_none() {
            let target = self
                .sel
                .clone()
                .or_else(|| self.shown.first().cloned());
            let Some(a) = target else {
                return;
            };
            if Arc::ptr_eq(&a, &self.hub.dispatcher) {
                return;
            }
            if let Some(h) = self.hooks.wall.clone() {
                h.select_agent(self, &a);
            }
            if let Some(h) = self.hooks.focus.clone() {
                h.show_focus(self, &a);
            }
        }
        let pane = self
            .focus
            .get::<crate::focus::FocusView>()
            .and_then(|fv| fv.borrow().chg.clone())
            .or_else(|| self.focus.get::<ChangesPane>());
        if let Some(pane) = pane {
            ChangesPane::toggle(&pane);
        }
    }

    /// Port of Go `(v *View) stageSession(a *Agent)` (stage.go).
    pub fn stage_session(&mut self, a: &Arc<Agent>) {
        let title = a.snapshot().meta.title;
        let hub = self.hub.clone();
        let a_bg = a.clone();
        let pv = self.pinned();
        std::thread::spawn(move || {
            let res = hub.stage_session(&a_bg);
            if let Some(pv) = pv {
                pv.update(move |v| {
                    let mut v = v.borrow_mut();
                    match res {
                        Err(e) => {
                            v.update_dialog(&format!("Could not stage {title}"), &e.to_string(), vec![]);
                        }
                        Ok(out) => {
                            let head = if out.hunks == 0 { "Nothing to stage" } else { "Staged" };
                            let body = sb_core::stage::staged_text(&title, &out);
                            v.update_dialog(head, &body, vec![]);
                        }
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn status_info_and_file_flag_match_go() {
        assert_eq!(status_info(b'A'), ("Added", "$diffAdd"));
        assert_eq!(status_info(b'D'), ("Deleted", "$diffDel"));
        assert_eq!(status_info(b'R'), ("Renamed", "$stNeed"));
        assert_eq!(status_info(b'M'), ("Modified", "$accent"));

        assert_eq!(
            file_flag(&FileDiff { path: "Cargo.lock".into(), ..Default::default() }),
            "generated"
        );
        assert_eq!(
            file_flag(&FileDiff { path: "vendor/foo/bar.go".into(), ..Default::default() }),
            "generated"
        );
        assert_eq!(
            file_flag(&FileDiff { path: "api/types.pb.go".into(), ..Default::default() }),
            "generated"
        );
        assert_eq!(
            file_flag(&FileDiff {
                path: "src/main.rs".into(),
                added: 700,
                deleted: 300,
                ..Default::default()
            }),
            "large change"
        );
        assert_eq!(
            file_flag(&FileDiff {
                path: "src/main.rs".into(),
                added: 10,
                deleted: 5,
                ..Default::default()
            }),
            ""
        );
    }

    #[test]
    fn changes_pane_renders_files_steps_and_handles_special_states() {
        let hub = Hub::new(BTreeMap::new(), "");
        let a = Agent::new(
            Arc::downgrade(&hub),
            Meta {
                id: "s1".into(),
                title: "Ford".into(),
                repo: "/repo".into(),
                ..Default::default()
            },
        );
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

        // Show 2 files: one modified, one binary
        let c = Changes {
            files: vec![
                FileDiff {
                    path: "src/a.rs".into(),
                    status: b'M',
                    added: 2,
                    deleted: 1,
                    lines: vec![
                        DiffLine { kind: b'@', text: "@@ -1,2 +1,3 @@".into(), ..Default::default() },
                        DiffLine { kind: b'+', new: 1, text: "fn hi() {}".into(), ..Default::default() },
                    ],
                    ..Default::default()
                },
                FileDiff {
                    path: "assets/logo.png".into(),
                    status: b'A',
                    binary: true,
                    ..Default::default()
                },
            ],
            added: 2,
            deleted: 1,
            ..Default::default()
        };
        ChangesPane::show(&pane, c);
        assert_eq!(pane.borrow().sel, "src/a.rs");
        assert!(pane.borrow().sum.as_ref().unwrap().prop_str("text").unwrap().contains("2 files · +2 −1"));

        // Step to binary file
        ChangesPane::step(&pane, 1);
        assert_eq!(pane.borrow().sel, "assets/logo.png");
        assert_eq!(
            pane.borrow().msg.as_ref().unwrap().prop_str("text").as_deref(),
            Some("Binary file, not shown.")
        );

        // Tile diff tag helper
        let tag = change_tag();
        show_tile_changes(&tag, Some(&pane.borrow().c));
        assert!(tag.prop_f64("width").unwrap_or(0.0) > 0.0);
        show_tile_changes(&tag, None);
        assert_eq!(tag.prop_f64("width"), Some(0.0));
    }
}
