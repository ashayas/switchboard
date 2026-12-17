//! Port of the UI portions of cleanup.go: Clean up header button, clean plan dialog,
//! row checkboxes/reasons, and background execution. Uses `sb_repo::cleanup` for pure
//! planning, keep-reason formatting, and `reply_asks` detection.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use caution::{button, checkbox, dialog, glass, hstack, label, panel, px, scroll, vstack, Align, A};
use sb_core::{Agent, Entry, EntryKind, Hub, Meta, State};
use sb_repo::cleanup::{keep_reasons, plan_cleanup, reply_asks, CleanFacts, CleanRow, CleanSession};

use crate::changes_view::archive::hub_archive;
use crate::changes_view::finish::plural;
use crate::icons::{StateMark, IC_BROOM, IC_LOADER};
use crate::view::{fill, View, CLEAN_ICON_W};

/// Port of Go `finished(s State) bool`.
pub fn finished_state(s: State) -> bool {
    matches!(s, State::Done | State::Ended | State::Failed)
}

/// Port of Go `lastReplyAsks(entries []Entry) bool`.
pub fn last_reply_asks(entries: &[Entry]) -> bool {
    for e in entries.iter().rev() {
        match e.kind {
            EntryKind::User => return false,
            EntryKind::Assistant => return reply_asks(&e.text),
            _ => {}
        }
    }
    false
}

/// Port of Go `leaveAfterReflecting(n int) string` (hub.go).
pub fn leave_after_reflecting(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => "1 operator session leaves once it reflects.".to_string(),
        _ => format!("{n} operator sessions leave once they reflect."),
    }
}

/// Port of Go `cleanResult(archive bool, done, reflecting int) string`.
pub fn clean_result(archive: bool, done: usize, reflecting: usize) -> String {
    let verb = if archive { "Archived " } else { "Cleared " };
    if done > 0 && reflecting > 0 {
        format!(
            "{verb}{}. {}",
            plural(done, "session"),
            leave_after_reflecting(reflecting)
        )
    } else if done > 0 {
        format!("{verb}{}.", plural(done, "session"))
    } else if reflecting > 0 {
        leave_after_reflecting(reflecting)
    } else {
        "Nothing to clean up.".to_string()
    }
}

/// Port of Go `cleanPlan`.
#[derive(Default)]
pub struct CleanPlan {
    pub archive: bool,
    pub rows: Vec<CleanRow>,
    pub by_id: HashMap<String, Arc<Agent>>,
}

fn open_work(a: &Arc<Agent>) -> String {
    let m = a.snapshot().meta;
    if m.repo.is_empty() {
        return String::new();
    }
    let work_in = sb_repo::WorkIn {
        cwd: m.cwd.clone(),
        repo: m.repo.clone(),
        worktree: m.worktree.clone(),
        work_branch: m.work_branch.clone(),
        ignored: m.setup_ignored.clone(),
        checkpoints: m.checkpoints.clone(),
        touched: m.touched.clone(),
        edited: Vec::new(),
        others: Vec::new(),
    };
    let w = sb_repo::Direct::default().work(&work_in);
    if !w.err.is_empty() {
        if m.worktree.is_empty() && !std::path::Path::new(&m.cwd).exists() {
            return String::new();
        }
        return "work Switchboard could not check".to_string();
    }
    let mut parts = Vec::new();
    let n = w.files.iter().filter(|f| f.status == "uncommitted").count();
    if n > 0 {
        parts.push(plural(n, "uncommitted file"));
    }
    if !w.left.is_empty() {
        parts.push(w.left);
    }
    parts.join(" and ")
}

fn clean_facts_of(a: &Arc<Agent>) -> CleanFacts {
    let s = a.snapshot();
    let m = &s.meta;
    let mut f = CleanFacts {
        open: open_work(a),
        asks: last_reply_asks(&s.entries),
        ..Default::default()
    };
    if f.open == "work Switchboard could not check" {
        f.open.clear();
        f.unchecked.push("its git work".to_string());
    }
    if m.host.is_empty() && !m.worktree.is_empty() && m.cloud.is_none() {
        match sb_platform::servers_in(std::path::Path::new(&m.worktree)) {
            Ok(srvs) => {
                f.servers = srvs.into_iter().map(|s| (s.name, s.port as u16)).collect();
            }
            Err(_) => f.unchecked.push("for running servers".to_string()),
        }
    }
    f
}

/// Port of Go `(h *Hub) cleanupPlan() cleanPlan`.
pub fn cleanup_plan(hub: &Arc<Hub>) -> CleanPlan {
    let mut list = Vec::new();
    let mut by_id = HashMap::new();
    for a in hub.agents() {
        if Arc::ptr_eq(&a, &hub.dispatcher) {
            continue;
        }
        let s = a.snapshot();
        by_id.insert(s.meta.id.clone(), a);
        list.push(CleanSession {
            id: s.meta.id,
            title: s.meta.title,
            goal: s.meta.goal,
            finished: finished_state(s.state),
            keep: Vec::new(),
        });
    }
    let mut rows = plan_cleanup(&list);
    for r in &mut rows {
        for s in &mut r.sessions {
            if let Some(a) = by_id.get(&s.id) {
                s.keep = keep_reasons(&clean_facts_of(a));
            }
        }
    }
    rows.sort_by(|a, b| b.clear().cmp(&a.clear()).then(a.title().cmp(b.title())));
    CleanPlan {
        archive: hub.settings().clean_archives(),
        rows,
        by_id,
    }
}

fn remove_agent(hub: &Arc<Hub>, a: &Arc<Agent>, drop_wt: bool) {
    let m: Meta = a.snapshot().meta;
    {
        let mut inner = hub.mu.lock();
        inner.agents.retain(|x| !Arc::ptr_eq(x, a));
        inner.drafts.remove(&a.uid);
    }
    if drop_wt && !m.worktree.is_empty() {
        let wt = sb_repo::Worktree {
            cwd: m.cwd.clone(),
            repo: m.repo.clone(),
            worktree: m.worktree.clone(),
            branch: m.work_branch.clone(),
            ignored: m.setup_ignored.clone(),
        };
        let _ = sb_repo::Direct::default().remove_worktree(&wt);
    }
    hub.save();
    hub.each(|v| v.agent_removed(a));
}

/// Port of Go `(h *Hub) cleanRows(rows, archive) string`.
pub fn clean_rows(
    hub: &Arc<Hub>,
    rows: &[CleanRow],
    by_id: &HashMap<String, Arc<Agent>>,
    archive: bool,
) -> String {
    let mut done = 0usize;
    for r in rows {
        for s in &r.sessions {
            let Some(a) = by_id.get(&s.id) else {
                continue;
            };
            if archive {
                hub_archive(hub, a);
                done += 1;
            } else {
                let m = a.snapshot().meta;
                let drop_wt = if !m.worktree.is_empty() {
                    let wt = sb_repo::Worktree {
                        cwd: m.cwd.clone(),
                        repo: m.repo.clone(),
                        worktree: m.worktree.clone(),
                        branch: m.work_branch.clone(),
                        ignored: m.setup_ignored.clone(),
                    };
                    sb_repo::Direct::default()
                        .leftovers(&wt)
                        .is_ok_and(|l| l.is_empty())
                } else {
                    false
                };
                remove_agent(hub, a, drop_wt);
                done += 1;
            }
        }
    }
    clean_result(archive, done, 0)
}

impl View {
    /// Port of Go `(v *View) cleanUp()`.
    pub fn clean_up(&mut self) {
        if self.clean_busy {
            return;
        }
        let status = label("Checking finished sessions for unfinished work…")
            .font_size(13.0)
            .color("$inkDim")
            .wrap()
            .anchor(A {
                left: px(20.0),
                right: px(20.0),
                top: px(16.0),
                ..A::default()
            });
        let d = dialog("Clean up").card_size(560.0, 180.0).kids([
            status,
            hstack()
                .gap(8.0)
                .anchor(A {
                    right: px(20.0),
                    bottom: px(18.0),
                    ..A::default()
                })
                .kids([button("Cancel").on_click(self.cb(View::close_dialog))]),
        ]);
        self.show_dialog(d.clone());
        let hub = self.hub.clone();
        if let Some(sess) = self.s.clone() {
            let me = self.weak();
            let pin = sess.pin(move |p: CleanPlan| {
                if let Some(v) = me.upgrade() {
                    let mut vb = v.borrow_mut();
                    if vb.dialog.as_ref() == Some(&d) {
                        vb.show_clean_plan(p);
                    }
                }
            });
            std::thread::spawn(move || {
                let p = cleanup_plan(&hub);
                pin.update(move |f| f(p));
            });
        }
    }

    /// Port of Go `(v *View) showCleanPlan(p)`.
    pub fn show_clean_plan(&mut self, p: CleanPlan) {
        let verb = if p.archive { "Archive" } else { "Remove" };
        if p.rows.is_empty() {
            let d = dialog("Clean up").card_size(440.0, 150.0).kids([
                label("No finished sessions to clean up.")
                    .font_size(13.0)
                    .color("$inkDim")
                    .anchor(A {
                        left: px(20.0),
                        right: px(20.0),
                        top: px(16.0),
                        ..A::default()
                    }),
                hstack()
                    .anchor(A {
                        right: px(20.0),
                        bottom: px(18.0),
                        ..A::default()
                    })
                    .kids([button("Close")
                        .primary()
                        .on_click(self.cb(View::close_dialog))]),
            ]);
            self.show_dialog(d);
            return;
        }

        let picked = Rc::new(RefCell::new(vec![false; p.rows.len()]));
        let act = button(verb).primary();
        let update_count = {
            let picked = picked.clone();
            let act = act.clone();
            Rc::new(move || {
                let n = picked.borrow().iter().filter(|&&b| b).count();
                if n == 0 {
                    act.set_label(verb);
                } else {
                    act.set_label(format!("{verb} {n}"));
                }
            })
        };

        let list = vstack().gap(10.0).align(Align::Stretch).anchor(A {
            left: px(0.0),
            right: px(0.0),
            top: px(0.0),
            ..A::default()
        });
        let mut height: f64 = 104.0;
        let add_heading = |height: &mut f64, text: &str| {
            list.add(label(text).font_size(12.0).weight(650).color("$inkDim"));
            *height += 28.0;
        };
        for (i, r) in p.rows.iter().enumerate() {
            if i == 0 && r.clear() {
                add_heading(&mut height, "Finished, nothing left to do");
            }
            if !r.clear() && (i == 0 || p.rows[i - 1].clear()) {
                add_heading(&mut height, "Kept, unless you tick them");
            }
            let init = r.clear();
            picked.borrow_mut()[i] = init;
            let lbl = if r.goal.is_empty() {
                r.title().to_string()
            } else {
                format!("Goal: {} ({})", r.goal, plural(r.sessions.len(), "session"))
            };
            let picked_c = picked.clone();
            let count_c = update_count.clone();
            let row = vstack().gap(2.0).align(Align::Stretch).kids([
                checkbox(&lbl, init).on_toggle(move |b| {
                    picked_c.borrow_mut()[i] = b;
                    count_c();
                }),
            ]);
            for why in r.reasons() {
                row.add(hstack().align(Align::Start).kids([
                    panel().w(26.0).h(1.0),
                    label(&why).font_size(12.0).color("$stNeed").wrap().fill(1.0),
                ]));
                height += 20.0;
            }
            list.add(row);
            height += 36.0;
        }
        update_count();

        let rows_all = Rc::new(p.rows);
        let by_id = Arc::new(p.by_id);
        let archive = p.archive;
        let me = self.weak();
        let picked_run = picked.clone();
        act.on_click(move || {
            let chosen: Vec<CleanRow> = rows_all
                .iter()
                .enumerate()
                .filter(|(i, _)| picked_run.borrow()[*i])
                .map(|(_, r)| CleanRow {
                    goal: r.goal.clone(),
                    sessions: r.sessions.clone(),
                })
                .collect();
            if chosen.is_empty() {
                return;
            }
            let Some(v) = me.upgrade() else {
                return;
            };
            let (hub, pv) = {
                let mut vb = v.borrow_mut();
                vb.close_dialog();
                vb.clean_busy = true;
                vb.draw_clean();
                (vb.hub.clone(), vb.pinned())
            };
            let by_id = by_id.clone();
            std::thread::spawn(move || {
                let msg = clean_rows(&hub, &chosen, &by_id, archive);
                if let Some(pv) = pv {
                    pv.update(move |v| {
                        let mut vb = v.borrow_mut();
                        vb.clean_busy = false;
                        vb.draw_clean();
                        vb.check_cleanup();
                        vb.toast(&msg);
                    });
                }
            });
        });

        let d = dialog("Clean up")
            .card_size(560.0, height.min(600.0))
            .kids([
                scroll()
                    .anchor(A {
                        left: px(20.0),
                        right: px(20.0),
                        top: px(12.0),
                        bottom: px(64.0),
                        ..A::default()
                    })
                    .kids([list]),
                hstack()
                    .gap(8.0)
                    .anchor(A {
                        right: px(20.0),
                        bottom: px(18.0),
                        ..A::default()
                    })
                    .kids([button("Cancel").on_click(self.cb(View::close_dialog)), act]),
            ]);
        self.show_dialog(d);
    }

    /// Port of Go `(v *View) buildClean()`.
    pub fn build_clean(&mut self) {
        let mark = StateMark::new(&self.set, None, IC_BROOM, 14.0, "$inkDim");
        mark.box_.anchor(A {
            center_x: px(0.0),
            center_y: px(0.0),
            ..A::default()
        });
        let cb = self.cb(View::clean_up);
        let pick = glass()
            .hover_fill("$hover")
            .anchor(fill())
            .on_pick(move |_, _, _| cb());
        let btn = panel()
            .w(CLEAN_ICON_W)
            .h(CLEAN_ICON_W)
            .radius(7.0)
            .bg("$panelAlt")
            .border("$edgeSoft", 1.0)
            .kids([mark.box_.clone(), pick.clone()]);
        self.clean_icon = Some(mark);
        self.clean_pick = Some(pick);
        self.clean_btn = Some(btn);
        self.draw_clean();
    }

    /// Port of Go `(v *View) drawClean()`.
    pub fn draw_clean(&mut self) {
        let (Some(pick), Some(icon)) = (&self.clean_pick, &self.clean_icon) else {
            return;
        };
        if self.clean_busy {
            icon.set(&self.set, IC_LOADER, "$stWork");
            pick.tip("Cleaning up…");
        } else {
            icon.set(&self.set, IC_BROOM, "$inkDim");
            pick.tip("Clean up finished sessions");
        }
    }

    /// Port of Go `(v *View) checkCleanup()`.
    pub fn check_cleanup(&mut self) {
        let mut list = Vec::new();
        for a in &self.order {
            if Arc::ptr_eq(a, &self.hub.dispatcher) {
                continue;
            }
            let snap = a.snapshot();
            list.push(CleanSession {
                id: snap.meta.id,
                title: snap.meta.title,
                goal: snap.meta.goal,
                finished: finished_state(snap.state),
                keep: Vec::new(),
            });
        }
        let some = !plan_cleanup(&list).is_empty();
        if some != self.cleanable {
            self.cleanable = some;
            self.fit_header();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_plan_dialog_builds_headings_and_checkboxes() {
        let hub = Hub::new(Default::default(), "");
        let view = View::new(None, hub, false);
        view.borrow_mut().body = Some(panel());
        view.borrow_mut().build_clean();
        assert_eq!(
            view.borrow()
                .clean_pick
                .as_ref()
                .unwrap()
                .prop_str("tip")
                .as_deref(),
            Some("Clean up finished sessions")
        );

        let rows = plan_cleanup(&[
            CleanSession {
                id: "1".into(),
                title: "e".into(),
                finished: true,
                ..Default::default()
            },
            CleanSession {
                id: "2".into(),
                title: "f".into(),
                finished: true,
                keep: vec!["its last reply asks you something".into()],
                ..Default::default()
            },
        ]);
        view.borrow_mut().show_clean_plan(CleanPlan {
            archive: true,
            rows,
            by_id: HashMap::new(),
        });
        let dlg = view.borrow().dialog.clone().expect("clean dialog");
        assert_eq!(dlg.prop_str("title").as_deref(), Some("Clean up"));
        assert_eq!(clean_result(true, 2, 0), "Archived 2 sessions.");
        assert_eq!(
            clean_result(false, 1, 1),
            "Cleared 1 session. 1 operator session leaves once it reflects."
        );
        assert_eq!(clean_result(true, 0, 0), "Nothing to clean up.");
    }
}
