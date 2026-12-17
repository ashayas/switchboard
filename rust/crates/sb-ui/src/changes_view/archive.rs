//! Port of the UI portions of archive.go: archiving sessions, Archived sessions screen,
//! search/snippet filtering, worktree-leftover checks, Restore/Remove actions, and empty
//! wall archived-count button.

use std::collections::HashMap;
use std::sync::Arc;

use caution::{
    button, dialog, dock_panel, glass, hstack, label, panel, px, scroll, text_field, vstack, Align,
    Dock, Node, A,
};
use chrono::{Datelike, Local};
use sb_core::time::{clock, GoTime};
use sb_core::{Agent, Hub, Meta, Snapshot, State};

use crate::changes_view::cleanup::finished_state;
use crate::changes_view::finish::short_path_on;
use crate::icons::{IC_ARCHIVE, IC_SEARCH};
use crate::measure::icon;
use crate::notes_view::short_path;
use crate::view::{clip, fill, set_kids, ArchRow, View, WALL_PAD};

/// Port of Go `tileHost(m Meta) string` (tile.go).
pub(crate) fn tile_host(m: &Meta) -> String {
    if m.cloud.is_some() {
        "cloud".to_string()
    } else if !m.host.is_empty() {
        m.host.clone()
    } else {
        String::new()
    }
}

/// Port of Go `searchWords(q string) []string` (search.go).
pub fn search_words(q: &str) -> Vec<String> {
    q.to_lowercase()
        .split_whitespace()
        .map(String::from)
        .collect()
}

fn contains_all(hay: &str, words: &[String]) -> bool {
    words.iter().all(|w| hay.contains(w.as_str()))
}

fn snippet(text: &str, words: &[String], n: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let low = text.to_lowercase();
    if low.len() != text.len() {
        return String::new();
    }
    let mut at: Option<usize> = None;
    for w in words {
        if let Some(i) = low.find(w.as_str()) {
            if at.is_none_or(|prev| i < prev) {
                at = Some(i);
            }
        }
    }
    let Some(at) = at else {
        return String::new();
    };
    let r: Vec<char> = text.chars().collect();
    let char_at = text[..at].chars().count();
    let (start, pre) = if char_at <= n / 3 {
        (0, "")
    } else {
        (char_at - n / 3, "…")
    };
    let (end, post) = if start + n >= r.len() {
        (r.len(), "")
    } else {
        (start + n, "…")
    };
    let mid: String = r[start..end].iter().collect();
    format!("{pre}{mid}{post}")
}

/// Port of Go `searchSession(s Snapshot, words []string) (bool, string)` (search.go).
pub fn search_session(s: &Snapshot, words: &[String]) -> (bool, String) {
    let m = &s.meta;
    let prompt = if !m.prompt.is_empty() {
        &m.prompt
    } else {
        &m.brief
    };
    let folder = if m.host.is_empty() {
        short_path(&m.cwd)
    } else {
        m.cwd.clone()
    };
    let branch = if !s.branch.is_empty() {
        s.branch.as_str()
    } else {
        m.work_branch.as_str()
    };
    let hay = format!("{}\n{prompt}\n{}\n{folder}\n{branch}", m.title, m.goal).to_lowercase();
    if !contains_all(&hay, words) {
        return (false, String::new());
    }
    if words.is_empty() || contains_all(&m.title.to_lowercase(), words) {
        return (true, String::new());
    }
    (true, snippet(prompt, words, 90))
}

/// Port of Go `agoLabel(at, now time.Time) string` (done.go).
pub fn ago_label(at: GoTime, now: GoTime) -> String {
    if at.is_zero() {
        return String::new();
    }
    let secs = (now.0 - at.0).num_seconds();
    if secs < 60 {
        return "just now".to_string();
    }
    if secs < 3600 {
        return format!("{}m ago", secs / 60);
    }
    if secs < 24 * 3600 {
        return format!("{}h ago", secs / 3600);
    }
    if secs < 7 * 24 * 3600 {
        return format!("{}d ago", secs / (24 * 3600));
    }
    let at_local = at.0.with_timezone(&Local);
    let now_local = now.0.with_timezone(&Local);
    if at_local.year() != now_local.year() {
        at_local.format("%b %-d, %Y").to_string()
    } else {
        at_local.format("%a %b %-d").to_string()
    }
}

/// Port of Go `newestArchived(list []*Agent) []Snapshot`.
pub fn newest_archived(list: &[Arc<Agent>]) -> Vec<Snapshot> {
    let mut out: Vec<Snapshot> = list.iter().map(|a| a.snapshot()).collect();
    out.sort_by(|x, y| y.meta.archived.0.cmp(&x.meta.archived.0));
    out
}

/// Port of Go `archWhere(s Snapshot) string`.
pub fn arch_where(s: &Snapshot) -> String {
    let m = &s.meta;
    let mut where_str = short_path_on(&m.host, &m.cwd);
    let h = tile_host(m);
    if !h.is_empty() {
        where_str = format!("{h}: {where_str}");
    }
    let b = if !s.branch.is_empty() {
        s.branch.as_str()
    } else {
        m.work_branch.as_str()
    };
    if !b.is_empty() {
        where_str.push_str("  ·  ");
        where_str.push_str(b);
    }
    if !m.goal.is_empty() {
        where_str = format!("{}  ·  {where_str}", m.goal);
    }
    where_str
}

/// Port of Go `(r *archRow) showSnippet(s string)`.
pub fn arch_row_show_snippet(r: &mut ArchRow, s: &str) {
    if s == r.shown {
        return;
    }
    r.shown = s.to_string();
    r.snip.remove();
    if s.is_empty() {
        r.node.h(60.0);
        return;
    }
    r.snip.set_text(s);
    r.text.add(r.snip.clone());
    r.node.h(80.0);
}

/// Hub helper mirroring Go `(h *Hub) isArchived(a)`.
pub fn hub_is_archived(hub: &Arc<Hub>, a: &Arc<Agent>) -> bool {
    hub.archived().iter().any(|x| Arc::ptr_eq(x, a))
}

/// Hub helper mirroring Go `(h *Hub) archive(a)` for UI actions.
pub fn hub_archive(hub: &Arc<Hub>, a: &Arc<Agent>) {
    if Arc::ptr_eq(a, &hub.dispatcher) {
        return;
    }
    let removed = {
        let mut inner = hub.mu.lock();
        if let Some(i) = inner.agents.iter().position(|x| Arc::ptr_eq(x, a)) {
            inner.agents.remove(i);
            inner.archived.push(a.clone());
            inner.drafts.remove(&a.uid);
            true
        } else {
            false
        }
    };
    if !removed {
        return;
    }
    a.mu.lock().meta.archived = clock::now();
    if let Some(mcp) = hub.mcp() {
        mcp.forget(a);
    }
    if let Some(br) = hub.browser() {
        let a_c = a.clone();
        std::thread::spawn(move || br.close(&a_c));
    }
    hub.save();
    hub.each(|v| {
        v.agent_removed(a);
    });
}

/// Hub helper mirroring Go `(h *Hub) Restore(a)` for UI actions.
pub fn hub_restore(hub: &Arc<Hub>, a: &Arc<Agent>) -> bool {
    let restored = {
        let mut inner = hub.mu.lock();
        if let Some(i) = inner.archived.iter().position(|x| Arc::ptr_eq(x, a)) {
            inner.archived.remove(i);
            inner.agents.push(a.clone());
            true
        } else {
            false
        }
    };
    if !restored {
        return false;
    }
    let goal = {
        let mut inner = a.mu.lock();
        inner.meta.archived = GoTime::zero();
        inner.state = State::Ended;
        inner.activity.clear();
        inner.meta.goal.clone()
    };
    if !goal.is_empty() {
        let mut inner = hub.mu.lock();
        inner.done_goals.remove(&goal);
    }
    hub.save();
    hub.each(|v| {
        v.agent_added(a);
    });
    true
}

impl View {
    /// Port of Go `(v *View) archiveSession(a)`.
    pub fn archive_session(&mut self, a: &Arc<Agent>) {
        if Arc::ptr_eq(a, &self.hub.dispatcher) {
            return;
        }
        let s = a.snapshot();
        let reflecting = a.mu.lock().refl.is_some();
        let reflects_on_end = self
            .hub
            .settings()
            .operators
            .iter()
            .any(|o| o.id == s.meta.operator);
        if finished_state(s.state) && !reflecting && !reflects_on_end {
            let hub = self.hub.clone();
            let a_c = a.clone();
            if self.s.is_some() {
                std::thread::spawn(move || hub_archive(&hub, &a_c));
            } else {
                hub_archive(&hub, &a_c);
            }
            self.toast(&format!("Archived {}.", s.meta.title));
            return;
        }
        let text = if reflecting {
            "It is writing what it learned to memory. Archiving it waits for that, then stops it and takes it off the wall."
        } else if reflects_on_end {
            "It first takes up to 2 minutes to write what it learned to memory, then stops and leaves the wall. Archived sessions can restore it."
        } else {
            "This stops its process and takes it off the wall. Its conversation and worktree stay, and Archived sessions can restore it."
        };
        let hub = self.hub.clone();
        let a_c = a.clone();
        let on_archive = self.cb(move |v| {
            v.close_dialog();
            let hub = hub.clone();
            let a_c = a_c.clone();
            if v.s.is_some() {
                std::thread::spawn(move || hub_archive(&hub, &a_c));
            } else {
                hub_archive(&hub, &a_c);
            }
        });
        let d = dialog(format!("Archive {}?", s.meta.title))
            .card_size(440.0, 170.0)
            .kids([
                label(text)
                    .font_size(13.0)
                    .color("$inkDim")
                    .wrap()
                    .anchor(A {
                        left: px(20.0),
                        right: px(20.0),
                        top: px(16.0),
                        ..A::default()
                    }),
                hstack()
                    .gap(8.0)
                    .anchor(A {
                        right: px(20.0),
                        bottom: px(20.0),
                        ..A::default()
                    })
                    .kids([
                        button("Cancel").on_click(self.cb(View::close_dialog)),
                        button("Archive").primary().on_click(on_archive),
                    ]),
            ]);
        self.show_dialog(d);
    }

    /// Port of Go `(v *View) openArchived()`.
    pub fn open_archived(&mut self) {
        if self.arch_screen.is_none() {
            let me = self.weak();
            let arch_field = text_field("")
                .placeholder("Search titles and prompts")
                .on_input(move |q| {
                    if let Some(v) = me.upgrade() {
                        let mut vb = v.borrow_mut();
                        vb.arch_query = q.to_string();
                        vb.draw_archived();
                    }
                });
            let arch_list = vstack()
                .gap(8.0)
                .pad(WALL_PAD)
                .align(Align::Stretch)
                .anchor(A {
                    left: px(0.0),
                    right: px(0.0),
                    top: px(0.0),
                    ..A::default()
                });
            let arch_screen = panel().bg("$bg").anchor(fill()).kids([dock_panel()
                .anchor(fill())
                .kids([
                    panel().dock(Dock::Top).h(56.0).kids([
                        hstack()
                            .gap(12.0)
                            .align(Align::Center)
                            .anchor(A {
                                left: px(WALL_PAD),
                                center_y: px(0.0),
                                ..A::default()
                            })
                            .kids([
                                button("Back")
                                    .tip("Back to the wall (Esc)")
                                    .on_click(self.cb(View::close_archived)),
                                icon(IC_ARCHIVE, 16.0, "$inkDim"),
                                label("Archived sessions").font_size(15.0).weight(650),
                            ]),
                        hstack()
                            .gap(8.0)
                            .align(Align::Center)
                            .w(320.0)
                            .anchor(A {
                                right: px(WALL_PAD),
                                center_y: px(0.0),
                                ..A::default()
                            })
                            .kids([
                                icon(IC_SEARCH, 14.0, "$inkFaint"),
                                arch_field.fill(1.0),
                            ]),
                        panel().h(1.0).bg("$edgeSoft").anchor(A {
                            left: px(0.0),
                            right: px(0.0),
                            bottom: px(0.0),
                            ..A::default()
                        }),
                    ]),
                    panel().kids([
                        glass().anchor(fill()).on_pick(|_, _, _| {}),
                        scroll().anchor(fill()).kids([arch_list.clone()]),
                    ]),
                ])]);
            self.arch_field = Some(arch_field);
            self.arch_list = Some(arch_list);
            self.arch_screen = Some(arch_screen);
        }
        if let Some(h) = self.hooks.focus.clone() {
            h.close_focus(self);
        }
        if let Some(ds) = &self.done_screen {
            ds.remove();
        }
        self.arch_checked.clear();
        self.draw_archived();
        if let (Some(screen), Some(field)) = (&self.arch_screen, &self.field) {
            if screen.parent().is_none() {
                field.add(screen.clone());
            }
        }
        if let Some(f) = &self.arch_field {
            f.focus();
        }
    }

    /// Port of Go `(v *View) closeArchived()`.
    pub fn close_archived(&mut self) {
        if let Some(s) = &self.arch_screen {
            s.remove();
        }
    }

    /// Port of Go `(v *View) archivedOpen()`.
    pub fn archived_open(&self) -> bool {
        self.arch_screen
            .as_ref()
            .is_some_and(|s| s.parent().is_some())
    }

    /// Port of Go `(v *View) archivedChanged()`.
    pub fn archived_changed(&mut self) {
        if let Some(h) = self.hooks.wall.clone() {
            h.layout_wall(self);
        }
        if self.archived_open() {
            self.draw_archived();
        }
    }

    /// Port of Go `(v *View) drawArchived()`.
    pub fn draw_archived(&mut self) {
        let Some(arch_list) = self.arch_list.clone() else {
            return;
        };
        let list = self.hub.archived();
        if list.is_empty() {
            self.arch_rows.clear();
            let empty = self
                .arch_empty
                .get_or_insert_with(|| {
                    vstack()
                        .gap(6.0)
                        .align(Align::Center)
                        .pad(60.0)
                        .kids([
                            icon(IC_ARCHIVE, 32.0, "$inkFaint"),
                            label("No archived sessions").font_size(17.0).weight(650),
                            label("Right-click a session on the wall and choose Archive to put it here.")
                                .font_size(13.0)
                                .color("$inkDim"),
                        ])
                })
                .clone();
            set_kids(&arch_list, &[empty]);
            return;
        }
        let mut by_id: HashMap<String, Arc<Agent>> = HashMap::new();
        for a in &list {
            by_id.insert(a.snapshot().meta.id, a.clone());
        }
        let now = clock::now();
        let words = search_words(&self.arch_query);
        let mut rows: HashMap<u64, ArchRow> = HashMap::new();
        let mut kids: Vec<Node> = Vec::new();
        for s in newest_archived(&list) {
            let (ok, snip) = search_session(&s, &words);
            if !ok {
                continue;
            }
            let Some(a) = by_id.get(&s.meta.id).cloned() else {
                continue;
            };
            let m = s.meta.clone();
            let mut r = match self.arch_rows.get(&a.uid) {
                Some(existing) if existing.title == m.title => existing.clone(),
                _ => self.arch_row(&a, &m),
            };
            let (left, color) = self.arch_left_label(&a, &m);
            r.where_.set_text(arch_where(&s));
            r.left.set_text(left).color(color);
            r.ago
                .set_text(format!("Archived {}", ago_label(m.archived, now)));
            arch_row_show_snippet(&mut r, &snip);
            kids.push(r.node.clone());
            rows.insert(a.uid, r);
        }
        self.arch_rows = rows;
        if kids.is_empty() {
            kids.push(
                vstack()
                    .gap(6.0)
                    .align(Align::Center)
                    .pad(60.0)
                    .kids([
                        icon(IC_SEARCH, 32.0, "$inkFaint"),
                        label("No archived sessions match")
                            .font_size(17.0)
                            .weight(650),
                        label(clip(self.arch_query.trim(), 80))
                            .font_size(13.0)
                            .color("$inkDim"),
                    ]),
            );
        }
        set_kids(&arch_list, &kids);
    }

    /// Port of Go `(v *View) archRow(a, m)`.
    pub fn arch_row(&self, a: &Arc<Agent>, m: &Meta) -> ArchRow {
        let where_ = label("").font_size(12.0).color("$inkDim");
        let snip = label("").font_size(12.0).color("$inkFaint");
        let left = label("").font_size(12.0);
        let ago = label("").font_size(12.0).color("$inkDim");
        let text = vstack()
            .gap(4.0)
            .fill(1.0)
            .clips()
            .kids([label(clip(&m.title, 60)).font_size(14.0).weight(620), where_.clone()]);

        let a_open = a.clone();
        let on_open = self.cb(move |v| v.open_archived_session(&a_open));
        let a_restore = a.clone();
        let hub_restore_c = self.hub.clone();
        let on_restore = self.cb(move |v| {
            let hub = hub_restore_c.clone();
            let a = a_restore.clone();
            if let Some(pv) = v.pinned() {
                std::thread::spawn(move || {
                    if hub_restore(&hub, &a) {
                        pv.update(|v| v.borrow_mut().archived_changed());
                    }
                });
            } else if hub_restore(&hub, &a) {
                v.archived_changed();
            }
        });
        let a_rm = a.clone();
        let on_remove = self.cb(move |v| {
            if let Some(h) = v.hooks.wall.clone() {
                h.confirm_remove(v, &a_rm);
            }
        });

        let node = panel()
            .h(60.0)
            .bg("$panel")
            .radius(10.0)
            .border("$edgeSoft", 1.0)
            .clips()
            .kids([
                glass()
                    .hover_fill("$hover")
                    .anchor(fill())
                    .tip(format!("{}  ·  Read this session", m.title))
                    .on_pick(move |_, _, _| on_open()),
                hstack()
                    .gap(12.0)
                    .align(Align::Center)
                    .anchor(A {
                        left: px(16.0),
                        right: px(12.0),
                        center_y: px(0.0),
                        ..A::default()
                    })
                    .kids([
                        icon(IC_ARCHIVE, 15.0, "$inkFaint"),
                        text.clone(),
                        left.clone(),
                        ago.clone(),
                        button("Restore")
                            .tip(format!("Put {} back on the wall", m.title))
                            .on_click(on_restore),
                        button("Remove").on_click(on_remove),
                    ]),
            ]);

        ArchRow {
            node,
            text,
            where_,
            snip,
            left,
            ago,
            title: m.title.clone(),
            shown: String::new(),
        }
    }

    /// Port of Go `(v *View) archLeftLabel(a, m)`.
    pub fn arch_left_label(&mut self, a: &Arc<Agent>, m: &Meta) -> (String, &'static str) {
        if m.worktree.is_empty() {
            return (String::new(), "$inkFaint");
        }
        if !self.arch_checked.get(&a.uid).copied().unwrap_or(false) {
            self.arch_checked.insert(a.uid, true);
            if let Some(pv) = self.pinned() {
                let wt = sb_repo::Worktree {
                    cwd: m.cwd.clone(),
                    repo: m.repo.clone(),
                    worktree: m.worktree.clone(),
                    branch: m.work_branch.clone(),
                    ignored: m.setup_ignored.clone(),
                };
                let uid = a.uid;
                std::thread::spawn(move || {
                    let l = match sb_repo::Direct::default().leftovers(&wt) {
                        Err(_) => "Worktree could not be checked".to_string(),
                        Ok(s) if s.is_empty() => "Worktree merged or pushed".to_string(),
                        Ok(s) => format!("Worktree has {s}"),
                    };
                    pv.update(move |v| {
                        let mut vb = v.borrow_mut();
                        vb.arch_left.insert(uid, l);
                        if vb.archived_open() {
                            vb.draw_archived();
                        }
                    });
                });
            }
        }
        let left = self
            .arch_left
            .get(&a.uid)
            .cloned()
            .unwrap_or_else(|| "Checking its worktree…".to_string());
        if left == "Worktree merged or pushed" || left == "Checking its worktree…" {
            (left, "$inkFaint")
        } else {
            (left, "$stNeed")
        }
    }

    /// Port of Go `(v *View) openArchivedSession(a)`.
    pub fn open_archived_session(&mut self, a: &Arc<Agent>) {
        self.close_archived();
        let hub = self.hub.clone();
        let a_c = a.clone();
        if let Some(pv) = self.pinned() {
            std::thread::spawn(move || {
                pv.update(move |v| {
                    let mut vb = v.borrow_mut();
                    if hub_is_archived(&hub, &a_c) {
                        if let Some(h) = vb.hooks.focus.clone() {
                            h.show_focus(&mut vb, &a_c);
                        }
                    }
                });
            });
        } else if hub_is_archived(&hub, &a_c) {
            if let Some(h) = self.hooks.focus.clone() {
                h.show_focus(self, &a_c);
            }
        }
    }

    /// Port of Go `(v *View) syncEmptyArchived()`.
    pub fn sync_empty_archived(&mut self) {
        let Some(empty_arch) = self.empty_arch.clone() else {
            return;
        };
        let n = self.hub.archived().len();
        let lbl = match n {
            0 => String::new(),
            1 => "1 archived session".to_string(),
            _ => format!("{n} archived sessions"),
        };
        if lbl == self.empty_arch_label {
            return;
        }
        self.empty_arch_label = lbl.clone();
        empty_arch.clear();
        if n > 0 {
            empty_arch.add(
                button(&lbl)
                    .tip("Show the archived sessions")
                    .on_click(self.cb(View::open_archived)),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_restore_and_archived_screen_work() {
        let tmp = tempfile::tempdir().unwrap();
        let state_path = tmp.path().join("state.json");
        let hub = Hub::new(Default::default(), state_path.to_str().unwrap());
        let a = Agent::new(
            Arc::downgrade(&hub),
            Meta {
                id: "arthur".into(),
                title: "Arthur".into(),
                cwd: tmp.path().to_string_lossy().into(),
                mode: "default".into(),
                goal: "Tea".into(),
                prompt: "Brew a cup of Earl Grey tea".into(),
                ..Default::default()
            },
        );
        hub.mu.lock().agents.push(a.clone());
        hub.save();

        hub_archive(&hub, &a);
        assert!(hub.agents().is_empty());
        assert_eq!(hub.archived().len(), 1);
        assert!(!a.snapshot().meta.archived.is_zero());

        // Open archived view and filter by prompt word
        let view = View::new(None, hub.clone(), false);
        view.borrow_mut().field = Some(panel());
        view.borrow_mut().empty_arch = Some(panel());
        view.borrow_mut().sync_empty_archived();
        assert_eq!(view.borrow().empty_arch_label, "1 archived session");

        view.borrow_mut().open_archived();
        assert!(view.borrow().archived_open());
        assert_eq!(view.borrow().arch_rows.len(), 1);

        view.borrow_mut().arch_query = "earl".into();
        view.borrow_mut().draw_archived();
        let row = view.borrow().arch_rows.get(&a.uid).cloned().expect("row");
        assert!(row.shown.contains("Earl Grey"));
        assert_eq!(row.node.prop_f64("height"), Some(80.0));

        // Restore puts agent back on wall
        assert!(hub_restore(&hub, &a));
        assert_eq!(hub.agents().len(), 1);
        assert!(hub.archived().is_empty());
        assert_eq!(a.snapshot().state, State::Ended);
        assert!(a.snapshot().meta.archived.is_zero());
    }

    #[test]
    fn test_clean_up_mode_and_ago_label() {
        use crate::changes_view::cleanup::{clean_rows, cleanup_plan};
        for mode in ["", "remove"] {
            let hub = Hub::new(Default::default(), "");
            hub.mu.lock().settings.clean_up = mode.to_string();
            for (id, title, goal) in [("x", "x", "G"), ("y", "y", "")] {
                let a = Agent::new(
                    Arc::downgrade(&hub),
                    Meta {
                        id: id.into(),
                        title: title.into(),
                        goal: goal.into(),
                        mode: "default".into(),
                        ..Default::default()
                    },
                );
                a.mu.lock().state = State::Done;
                hub.mu.lock().agents.push(a);
            }
            let plan = cleanup_plan(&hub);
            let clear_rows: Vec<_> = plan
                .rows
                .into_iter()
                .filter(|r| r.clear())
                .collect();
            clean_rows(&hub, &clear_rows, &plan.by_id, plan.archive);
            let want_archived = if mode.is_empty() { 2 } else { 0 };
            assert!(hub.agents().is_empty(), "mode {mode:?}");
            assert_eq!(hub.archived().len(), want_archived, "mode {mode:?}");
        }

        let now = clock::now();
        assert_eq!(ago_label(GoTime::zero(), now), "");
        assert_eq!(
            ago_label(GoTime(now.0 - chrono::Duration::seconds(30)), now),
            "just now"
        );
        assert_eq!(
            ago_label(GoTime(now.0 - chrono::Duration::minutes(7)), now),
            "7m ago"
        );
        assert_eq!(
            ago_label(GoTime(now.0 - chrono::Duration::hours(5)), now),
            "5h ago"
        );
        assert_eq!(
            ago_label(GoTime(now.0 - chrono::Duration::days(3)), now),
            "3d ago"
        );
    }
}
