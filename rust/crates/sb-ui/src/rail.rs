//! Port of rail.go: focus-view left session rail, ordering, section/project headers,
//! `RailRow`, sidebar split resize, keyboard stepping (`rail_step`, `after_removal`),
//! plus shared session summary helpers (`project_of`, `unseen`, `status_spans`).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use caution::{button, glass, hsplit, hstack, label, panel, px, scroll, vstack, Align, Node, Span, A};
use sb_core::time::{clock, GoTime};
use sb_core::traits::HostState;
use sb_core::{group_of, state_word, Agent, Entry, EntryKind, Meta, Snapshot, State, Sub};

use crate::icons::{
    find_operator, session_glyph, state_icon, state_token, thinking, Glint, StateMark, IC_FOLDER,
    IC_LAYERS, IC_SPARKLES,
};
use crate::markdown::{
    collapse_spans, markdown_spans, one_line_spans, plain_spans, preview_text, span_text,
    text_spans,
};
use crate::measure::icon;
use crate::menubar::plain_tool;
use crate::view::{fill, set_kids, FlagRow, OpSlot, SessionKey, View};

pub const SIDEBAR_DEFAULT: f64 = 264.0;
pub const SIDEBAR_MIN: f64 = 200.0;
pub const SIDEBAR_MAX: f64 = 480.0;
pub const MAIN_MIN: f64 = 420.0;

pub const STATE_ORDER: [&str; 8] = ["need", "work", "bg", "wait", "fail", "int", "done", "ended"];
pub const RAIL_SECTIONS: [&str; 4] = ["Needs you", "Working", "Done", "Ended"];

/// Port of Go `railRow` (rail.go).
#[derive(Clone)]
pub struct RailRow {
    pub node: Node,
    pub bg: Node,
    pub title: Node,
    pub agent: Node,
    pub line: Node,
    pub icon: StateMark,
    pub op: OpSlot,
    pub flags: FlagRow,
    pub line_fx: Glint,
}

/// Port of Go `railHead` (rail.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RailHead {
    pub section: String,
    pub project: String,
}

/// Port of Go `sidebarWidth(w)` (rail.go).
pub fn sidebar_width(w: f64) -> f64 {
    if w <= 0.0 {
        return SIDEBAR_DEFAULT;
    }
    w.clamp(SIDEBAR_MIN, SIDEBAR_MAX)
}

/// Port of Go `railSection(group)` (wall.go).
pub fn rail_section(group: &str) -> usize {
    match group {
        "need" => 0,
        "done" => 2,
        "ended" => 3,
        _ => 1,
    }
}

/// Port of Go `projectOf(m Meta)` (project.go).
pub fn project_of(m: &Meta) -> String {
    let base_of = |p: &str| -> String {
        if p.is_empty() {
            return ".".to_string();
        }
        let trimmed = p.trim_end_matches(['/', '\\']);
        if trimmed.is_empty() {
            return "/".to_string();
        }
        Path::new(trimmed)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| trimmed.to_string())
    };
    let mut name = if !m.repo.is_empty() {
        base_of(&m.repo)
    } else {
        base_of(&m.cwd)
    };
    if !m.host.is_empty() {
        name = format!("{name} ({})", m.host);
    }
    name
}

/// Port of Go `orderSessions(list, key, byProject)` (wall.go).
pub fn order_sessions<F>(list: &[Arc<Agent>], mut key: F, by_project: bool) -> Vec<Arc<Agent>>
where
    F: FnMut(&Arc<Agent>) -> SessionKey,
{
    let mut keys: HashMap<u64, SessionKey> = HashMap::with_capacity(list.len());
    for a in list {
        keys.insert(a.uid, key(a));
    }
    let state_idx = |g: &str| -> isize {
        STATE_ORDER
            .iter()
            .position(|&s| s == g)
            .map(|i| i as isize)
            .unwrap_or(-1)
    };
    let mut out = list.to_vec();
    out.sort_by(|x, y| {
        let kx = &keys[&x.uid];
        let ky = &keys[&y.uid];
        let c = state_idx(&kx.group).cmp(&state_idx(&ky.group));
        if c != std::cmp::Ordering::Equal || kx.group != "done" {
            return c;
        }
        ky.finished.0.cmp(&kx.finished.0)
    });
    if !by_project {
        return out;
    }
    let mut rank: HashMap<(usize, String), usize> = HashMap::new();
    for (i, a) in out.iter().enumerate() {
        let k = &keys[&a.uid];
        let place = (rail_section(&k.group), k.project.clone());
        rank.entry(place).or_insert(i);
    }
    out.sort_by(|x, y| {
        let kx = &keys[&x.uid];
        let ky = &keys[&y.uid];
        let rx = rank[&(rail_section(&kx.group), kx.project.clone())];
        let ry = rank[&(rail_section(&ky.group), ky.project.clone())];
        rx.cmp(&ry)
    });
    out
}

/// Port of Go `railHeads(keys, byProject)` (rail.go).
pub fn rail_heads(keys: &[SessionKey], by_project: bool) -> Vec<RailHead> {
    let mut sections = HashSet::new();
    for k in keys {
        sections.insert(rail_section(&k.group));
    }
    let mut out = vec![RailHead::default(); keys.len()];
    let mut cur: Option<usize> = None;
    let mut cur_project = String::new();
    for (i, k) in keys.iter().enumerate() {
        let s = rail_section(&k.group);
        if cur != Some(s) && sections.len() > 1 {
            out[i].section = RAIL_SECTIONS[s].to_string();
        }
        if by_project && (cur != Some(s) || k.project != cur_project) {
            out[i].project = k.project.clone();
        }
        cur = Some(s);
        cur_project = k.project.clone();
    }
    out
}

/// Port of Go `railStep(disp, sessions, cur, d)` (rail.go).
pub fn rail_step(
    disp: &Arc<Agent>,
    sessions: &[Arc<Agent>],
    cur: &Arc<Agent>,
    d: isize,
) -> Option<Arc<Agent>> {
    let mut list = Vec::with_capacity(sessions.len() + 1);
    list.push(disp.clone());
    list.extend(sessions.iter().cloned());
    let n = list.len() as isize;
    for (i, a) in list.iter().enumerate() {
        if Arc::ptr_eq(a, cur) {
            let next = ((i as isize + d).rem_euclid(n)) as usize;
            return Some(list[next].clone());
        }
    }
    None
}

/// Port of Go `afterRemoval(disp, sessions, removed)` (rail.go).
pub fn after_removal(
    disp: &Arc<Agent>,
    sessions: &[Arc<Agent>],
    removed: &Arc<Agent>,
) -> Arc<Agent> {
    if let Some(i) = sessions.iter().position(|a| Arc::ptr_eq(a, removed)) {
        if i + 1 < sessions.len() {
            return sessions[i + 1].clone();
        }
        if i > 0 {
            return sessions[i - 1].clone();
        }
    }
    disp.clone()
}

// ---------------------------------------------------------------- seen & status helpers

pub fn labelled_other(e: &Entry) -> bool {
    match e.kind {
        EntryKind::Assistant | EntryKind::Error => true,
        EntryKind::User => matches!(e.from.as_str(), "dispatcher" | "switchboard" | "parent"),
        _ => false,
    }
}

pub fn new_since(es: &[Entry], seen: GoTime) -> Option<usize> {
    if seen.is_zero() {
        return None;
    }
    es.iter()
        .position(|e| labelled_other(e) && e.at.0 > seen.0)
}

/// Port of Go `unseen(s Snapshot)` (seen.go).
pub fn unseen(s: &Snapshot) -> bool {
    new_since(&s.entries, s.meta.seen).is_some()
}

pub fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn last_reply(entries: &[Entry]) -> &str {
    for e in entries.iter().rev() {
        if e.kind == EntryKind::Assistant && !e.text.trim().is_empty() {
            return &e.text;
        }
    }
    ""
}

pub fn plain_activity(act: &str) -> String {
    let (tool, rest) = act.split_once(' ').unwrap_or((act, ""));
    if matches!(tool, "Thinking" | "Writing" | "Starting" | "Reflecting") {
        return act.to_string();
    }
    let s = plain_tool(tool, rest);
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
        None => s,
    }
}

pub fn helper_line(subs: &[Sub]) -> String {
    for s in subs.iter().rev() {
        if !s.bg && !s.activity.is_empty() {
            return format!("Helper {}: {}", s.desc, plain_activity(&s.activity));
        }
    }
    String::new()
}

pub fn waiting_on(subs: &[Sub]) -> String {
    let bg: Vec<&Sub> = subs.iter().filter(|s| s.bg).collect();
    if bg.is_empty() {
        return state_word("bg").to_string();
    }
    if bg.len() == 1 {
        let name = if !bg[0].desc.is_empty() {
            &bg[0].desc
        } else {
            &bg[0].cmd
        };
        if !name.is_empty() {
            return format!("Waiting on {name}");
        }
    }
    format!("Waiting on {} background tasks", bg.len())
}

fn cloud_name(kind: &str) -> &str {
    if kind == "codex" {
        "Codex Cloud"
    } else {
        "claude.ai"
    }
}

fn finish_title(cli: &str) -> &str {
    if cli == "glab" {
        "MR"
    } else {
        "PR"
    }
}

fn finish_noun(cli: &str) -> &str {
    if cli == "glab" {
        "merge request"
    } else {
        "pull request"
    }
}

pub fn resume_label(at: GoTime, now: GoTime) -> String {
    if at.is_zero() {
        return "soon".to_string();
    }
    let diff = at.0 - now.0;
    if diff.num_seconds() <= 60 {
        return "in a moment".to_string();
    }
    let local = at.0.with_timezone(&chrono::Local);
    if diff.num_hours() < 24 {
        local.format("%H:%M").to_string()
    } else {
        local.format("%a %H:%M").to_string()
    }
}

/// Port of Go `statusText(s Snapshot)` (tile.go).
pub fn status_text(s: &Snapshot) -> (Vec<Span>, &'static str) {
    if s.state == State::NeedsYou && !s.pending.is_empty() {
        let p = &s.pending[0];
        if !p.questions.is_empty() {
            let mut out = plain_spans("Asks: ");
            out.extend(one_line_spans(&text_spans(&p.questions[0].question)));
            return (out, "$stNeed");
        }
        if p.tool == "ExitPlanMode" {
            return (plain_spans("Has a plan for you to review"), "$stNeed");
        }
        return (
            plain_spans(&format!("Wants to {}", plain_tool(&p.tool, &p.summary))),
            "$stNeed",
        );
    }
    match s.state {
        State::Failed => return (plain_spans(&one_line(&s.err)), "$stFail"),
        State::Waiting => {
            return (
                plain_spans(&format!(
                    "{}, resumes {}",
                    state_word("wait"),
                    resume_label(s.meta.resume_at, clock::now())
                )),
                "$stNeed",
            )
        }
        State::Working | State::Starting => {
            let h = helper_line(&s.subs);
            if !h.is_empty() {
                return (plain_spans(&h), "$ink");
            }
            if s.activity.is_empty() {
                return (plain_spans("Starting"), "$inkDim");
            }
            return (plain_spans(&plain_activity(&s.activity)), "$ink");
        }
        State::Background => return (plain_spans(&waiting_on(&s.subs)), "$stBg"),
        _ => {}
    }
    if s.meta.held {
        return (plain_spans("Waiting for a free session slot"), "$inkDim");
    }
    if s.state == State::Interrupted {
        if s.meta.last == "background" {
            return (
                plain_spans(
                    "Its background work stopped when Switchboard quit. A message picks it up again.",
                ),
                "$stNeed",
            );
        }
        return (
            plain_spans(
                "Switchboard quit in the middle of its turn. A message picks it up again.",
            ),
            "$stNeed",
        );
    }
    let r = last_reply(&s.entries);
    if !r.is_empty() {
        return (one_line_spans(&markdown_spans(r)), "$inkDim");
    }
    if s.state == State::Ended {
        return (
            plain_spans(&format!("{}. A message picks it up again.", state_word("ended"))),
            "$inkFaint",
        );
    }
    (plain_spans("Waiting for your first message"), "$inkFaint")
}

/// Port of Go `statusSpans(s Snapshot)` (tile.go).
pub fn status_spans(s: &Snapshot, host_state: HostState) -> (Vec<Span>, &'static str) {
    let (mut spans, mut color) = status_text(s);
    if let Some(c) = &s.meta.cloud {
        if c.kind == "codex" {
            spans = plain_spans(&format!("In {}", cloud_name(&c.kind)));
            color = "$stWork";
            if c.done {
                spans = plain_spans(&format!(
                    "Finished in {}; bring it back from Commands",
                    cloud_name(&c.kind)
                ));
                color = "$stReady";
            } else if !c.status.is_empty() {
                spans.push(Span::new(format!(", {}", c.status)));
            }
        } else if !c.unread.is_empty() {
            spans = plain_spans(&format!(
                "Cannot read the cloud session: {}",
                one_line(&c.unread)
            ));
            color = "$stFail";
        } else if s.state == State::NeedsYou && !s.pending.is_empty() && s.pending[0].tool.is_empty()
        {
            let msg = format!("Needs you on claude.ai: {}", s.pending[0].summary);
            spans = plain_spans(msg.trim_end_matches(": "));
        } else if s.state == State::NeedsYou {
            spans.push(Span::new(" on claude.ai"));
        } else if c.status == "archived" {
            spans = plain_spans("Archived on claude.ai");
            color = "$inkFaint";
        } else if s.state == State::Done && !c.branch.is_empty() {
            spans = plain_spans(&format!(
                "Pushed {}; bring it back from Commands",
                c.branch
            ));
            color = "$stReady";
        }
    } else if !s.meta.host.is_empty() && host_state != HostState::Connected {
        let mut prefix = plain_spans(&format!("Offline: {} is unreachable  ·  ", s.meta.host));
        prefix.extend(spans);
        spans = prefix;
        color = "$stFail";
    }
    if let Some(f) = &s.finish {
        if !f.err.is_empty() {
            spans = plain_spans(&format!(
                "{} failed: {}",
                finish_title(&f.cli),
                one_line(&f.err)
            ));
            color = "$stFail";
        } else if f.draft.is_some() {
            spans = plain_spans(&format!("{} is ready to review", finish_title(&f.cli)));
            color = "$stReady";
        } else if f.busy {
            let mut prefix = plain_spans(&format!("Preparing the {}  ·  ", finish_noun(&f.cli)));
            prefix.extend(spans);
            spans = prefix;
        }
    }
    let n = s.queued.len();
    if n > 0 {
        let mut prefix = plain_spans(&if n == 1 {
            "1 message pending  ·  ".to_string()
        } else {
            format!("{n} messages pending  ·  ")
        });
        prefix.extend(spans);
        spans = prefix;
    }
    (spans, color)
}

// ---------------------------------------------------------------- View rail methods

impl View {
    /// Port of Go `(v *View) buildShell()` (rail.go).
    pub fn build_shell(&mut self) {
        let rail_list = vstack()
            .gap(2.0)
            .pad(8.0)
            .align(Align::Stretch)
            .anchor(A {
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                ..A::default()
            });
        self.rail_list = Some(rail_list.clone());
        self.rows.clear();
        let holder = panel().anchor(fill());
        self.holder = Some(holder.clone());
        let split = hsplit()
            .anchor(fill())
            .split_pos(sidebar_width(self.set.sidebar_w as f64))
            .split_min(SIDEBAR_MIN, MAIN_MIN);
        let split_cb = split.clone();
        let me = self.weak();
        split.on_split_resize(move |pos| {
            if let Some(v) = me.upgrade() {
                v.borrow_mut().resize_sidebar(&split_cb, pos);
            }
        });
        let shell = panel().bg("$panelAlt").anchor(fill()).kids([
            glass().anchor(fill()).on_pick(|_, _, _| {}),
            split.kids([
                panel()
                    .bg("$panelAlt")
                    .kids([scroll().no_fade().anchor(fill()).kids([rail_list])]),
                panel().kids([
                    holder,
                    panel()
                        .bg("$edgeSoft")
                        .anchor(A {
                            left: px(0.0),
                            top: px(0.0),
                            bottom: px(0.0),
                            ..A::default()
                        })
                        .w(1.0),
                ]),
            ]),
        ]);
        self.shell = Some(shell);
    }

    /// Port of Go `(v *View) resizeSidebar(split, pos)` (rail.go).
    pub fn resize_sidebar(&mut self, split: &Node, pos: f64) {
        let w = sidebar_width(pos);
        if w != pos {
            split.split_pos(w);
        }
        let hub = self.hub.clone();
        let wi = w as i64;
        std::thread::spawn(move || {
            crate::view::hub_update_settings(&hub, move |s| s.sidebar_w = wi);
        });
        if let Some(h) = self.hooks.focus.clone() {
            h.focus_measure_head(self);
        }
    }

    /// Port of Go `(v *View) sessionKey(a)` (wall.go).
    pub fn session_key(&self, a: &Arc<Agent>) -> SessionKey {
        let snap = self
            .hooks
            .wall
            .as_ref()
            .and_then(|h| h.tile_snap(self, a))
            .unwrap_or_else(|| a.snapshot());
        let state = self
            .hooks
            .wall
            .as_ref()
            .and_then(|h| h.tile_state(self, a))
            .unwrap_or(snap.state);
        let mut finished = snap.meta.finished;
        if finished.is_zero() {
            finished = last_active(&snap);
        }
        SessionKey {
            group: group_of(state).to_string(),
            project: project_of(&snap.meta),
            finished,
        }
    }

    /// Port of Go `(v *View) railOrder()` (rail.go).
    pub fn rail_order(&self) -> (Vec<Arc<Agent>>, bool) {
        let disp = self
            .hooks
            .wall
            .as_ref()
            .map(|h| h.display_agents(self))
            .unwrap_or_else(|| self.order.clone());
        let list = order_sessions(&disp, |a| self.session_key(a), true);
        let mut projects = HashSet::new();
        for a in &list {
            let meta = self
                .hooks
                .wall
                .as_ref()
                .and_then(|h| h.tile_snap(self, a))
                .map(|s| s.meta)
                .unwrap_or_else(|| a.meta());
            projects.insert(project_of(&meta));
        }
        (list, projects.len() > 1)
    }

    /// Port of Go `(v *View) layoutRail()` (rail.go).
    pub fn layout_rail(&mut self) {
        if self.focus.is_none() {
            return;
        }
        let Some(rail_list) = self.rail_list.clone() else {
            return;
        };
        let d = self.hub.dispatcher.clone();
        let mut kids = Vec::new();
        if !self.rows.contains_key(&d.uid) {
            let r = self.new_row(&d);
            self.rows.insert(d.uid, r);
        }
        kids.push(self.rows[&d.uid].node.clone());
        kids.push(panel().h(6.0));
        if let Some(h) = self.hooks.wall.clone() {
            if let Some(f) = h.filter_row(self, true) {
                kids.push(f);
                kids.push(panel().h(4.0));
            }
        }
        if let Some(f) = self.rail_filter() {
            kids.push(f);
            kids.push(panel().h(4.0));
        }
        let (list, head) = self.rail_order();
        let mut scripted: HashMap<u64, Node> = HashMap::new();
        if self.ui_slot("railRow").is_some() {
            let data = self.ui_now();
            let mut first = String::new();
            for a in &list {
                match self.ui_render_session("railRow", &data, a) {
                    Ok(out) => {
                        scripted.insert(a.uid, out);
                    }
                    Err(err) => {
                        if first.is_empty() {
                            first = err.to_string();
                        }
                    }
                }
            }
            if !first.is_empty() {
                let ui_name = self
                    .ui
                    .as_ref()
                    .map(|u| u.name.clone())
                    .unwrap_or_default();
                kids.push(crate::ui_slots::ui_notice(&ui_name, "railRow", &first));
                kids.push(panel().h(4.0));
            }
        }
        let keys: Vec<SessionKey> = list.iter().map(|a| self.session_key(a)).collect();
        let heads = rail_heads(&keys, head);
        for (i, a) in list.iter().enumerate() {
            let h = &heads[i];
            if !h.section.is_empty() {
                kids.push(
                    panel().h(30.0).no_fade().kids([label(h.section.to_uppercase())
                        .font_size(10.0)
                        .weight(650)
                        .color("$inkFaint")
                        .anchor(A {
                            left: px(12.0),
                            right: px(12.0),
                            bottom: px(2.0),
                            ..A::default()
                        })]),
                );
            }
            if !h.project.is_empty() {
                let row_h = if !h.section.is_empty() { 22.0 } else { 30.0 };
                kids.push(
                    panel().h(row_h).no_fade().kids([hstack()
                        .gap(6.0)
                        .align(Align::Center)
                        .anchor(A {
                            left: px(12.0),
                            right: px(12.0),
                            bottom: px(4.0),
                            ..A::default()
                        })
                        .kids([
                            icon(IC_FOLDER, 12.0, "$inkFaint"),
                            label(&h.project)
                                .font_size(11.0)
                                .weight(650)
                                .color("$inkFaint")
                                .fill(1.0),
                        ])]),
                );
            }
            if let Some(n) = scripted.get(&a.uid) {
                kids.push(n.clone());
                continue;
            }
            if !self.rows.contains_key(&a.uid) {
                let r = self.new_row(a);
                self.rows.insert(a.uid, r);
            }
            kids.push(self.rows[&a.uid].node.clone());
        }
        set_kids(&rail_list, &kids);
        self.update_row(&d, &d.snapshot());
        for a in &list {
            if scripted.contains_key(&a.uid) {
                continue;
            }
            let snap = self
                .hooks
                .wall
                .as_ref()
                .and_then(|h| h.tile_snap(self, a))
                .unwrap_or_else(|| a.snapshot());
            self.update_row(a, &snap);
        }
    }

    /// Port of Go `(v *View) newRow(a)` (rail.go).
    pub fn new_row(&self, a: &Arc<Agent>) -> RailRow {
        let ic = StateMark::new(&self.set, self.later(), "", 14.0, "$inkDim");
        let title = label("").font_size(13.0).weight(600).fill(1.0);
        let agent = icon("", 12.0, "$inkFaint");
        let me_link = self.weak();
        let line = preview_text(Vec::new(), move |raw| {
            if let Some(v) = me_link.upgrade() {
                v.borrow().open_link(raw);
            }
        })
        .font_size(12.0)
        .color("$inkDim");
        let op = OpSlot::new(11.0, 12);
        let flags = FlagRow::new();
        let line_fx = Glint::new(line.clone());
        let bg = panel().radius(8.0).anchor(fill());
        let a_pick = a.clone();
        let me_pick = self.weak();
        let node = panel().h(52.0).no_fade().kids([
            bg.clone(),
            glass()
                .hover_fill("$hover")
                .anchor(fill())
                .on_pick(move |_, _, _| {
                    if let Some(v) = me_pick.upgrade() {
                        v.borrow_mut().switch_to(&a_pick);
                    }
                }),
            hstack()
                .gap(8.0)
                .align(Align::Center)
                .anchor(A {
                    left: px(12.0),
                    right: px(12.0),
                    top: px(9.0),
                    ..A::default()
                })
                .kids([
                    ic.box_.clone(),
                    title.clone(),
                    op.box_.clone(),
                    agent.clone(),
                    flags.box_.clone(),
                ]),
            line.clone().anchor(A {
                left: px(34.0),
                right: px(12.0),
                top: px(30.0),
                ..A::default()
            }),
        ]);
        if !Arc::ptr_eq(a, &self.hub.dispatcher) {
            if let Some(h) = &self.hooks.wall {
                let items = h.session_menu(self, a);
                if !items.is_empty() {
                    node.context(items);
                }
            }
        }
        RailRow {
            node,
            bg,
            title,
            agent,
            line,
            icon: ic,
            op,
            flags,
            line_fx,
        }
    }

    /// Port of Go `(v *View) updateRow(a, s)` (rail.go).
    pub fn update_row(&mut self, a: &Arc<Agent>, s: &Snapshot) {
        if self.focus.is_none() || !self.rows.contains_key(&a.uid) {
            return;
        }
        let is_disp = Arc::ptr_eq(a, &self.hub.dispatcher);
        let focused = self
            .hooks
            .focus
            .as_ref()
            .and_then(|h| h.focus_agent(self))
            .is_some_and(|fa| Arc::ptr_eq(&fa, a));
        let host_st = self.hub.hosts().host_state(&s.meta.host);
        let (status, color) = status_spans(s, host_st);
        let shown = collapse_spans(&status);
        let shown_text = span_text(&shown);
        let is_thinking = thinking(s);
        let (glyph, mut ink) = if is_disp {
            (IC_SPARKLES.to_string(), "$inkFaint".to_string())
        } else {
            session_glyph(&self.set, &s.meta, "$inkFaint")
        };
        if unseen(s) {
            ink = "$accent".to_string();
        }
        let mut title = s.meta.title.clone();
        if s.meta.cloud.is_some() {
            title = format!("cloud: {title}");
        }
        let title_clean = title.split_whitespace().collect::<Vec<_>>().join(" ");
        let set = self.set.clone();
        let script_badges: Vec<crate::view::TileFlag> = self
            .hub
            .scripts()
            .as_any()
            .downcast_ref::<sb_scripts::ScriptHost>()
            .map(|host| {
                host.badges_for(a)
                    .into_iter()
                    .map(|f| crate::view::TileFlag {
                        glyph: f.glyph,
                        color: f.color,
                        tip: f.tip,
                        text: f.text,
                    })
                    .collect()
            })
            .unwrap_or_default();

        if let Some(mut r) = self.rows.remove(&a.uid) {
            r.icon
                .set(&set, state_icon(s.state), &format!("${}", state_token(s.state)));
            r.title.set_text(title_clean);
            crate::operator_wall::op_slot_show(&mut r.op, self, &s.meta.operator);
            r.agent.set_text(glyph).set_color(ink);
            crate::tile::flag_row_set(&mut r.flags, &script_badges);
            r.line.set_spans(shown).set_color(color);
            r.line_fx.set(&set, &shown_text, 12.0, false, is_thinking);
            r.bg.bg(if focused { "$userBg" } else { "$panelAlt" });
            self.rows.insert(a.uid, r);
        }
    }

    /// Port of Go `(v *View) switchTo(a)` (rail.go).
    pub fn switch_to(&mut self, a: &Arc<Agent>) {
        if self
            .hooks
            .focus
            .as_ref()
            .and_then(|h| h.focus_agent(self))
            .is_some_and(|fa| Arc::ptr_eq(&fa, a))
        {
            return;
        }
        if !Arc::ptr_eq(a, &self.hub.dispatcher) {
            if let Some(h) = self.hooks.wall.clone() {
                h.select_agent(self, a);
            } else {
                self.sel = Some(a.clone());
            }
        }
        if let Some(h) = self.hooks.focus.clone() {
            h.open_focus(self, a);
        }
    }

    /// Port of Go `(v *View) step(d)` (rail.go).
    pub fn step(&mut self, d: i32) {
        if let Some(h) = self.hooks.focus.clone() {
            if h.focus_step_changes(self, d) {
                return;
            }
        }
        if self.focus.is_none() {
            if let Some(h) = self.hooks.wall.clone() {
                h.move_sel(self, d);
            }
            return;
        }
        let Some(cur) = self.hooks.focus.as_ref().and_then(|h| h.focus_agent(self)) else {
            return;
        };
        let (list, _) = self.rail_order();
        let Some(next) = rail_step(&self.hub.dispatcher, &list, &cur, d as isize) else {
            return;
        };
        if !Arc::ptr_eq(&next, &self.hub.dispatcher) {
            if let Some(h) = self.hooks.wall.clone() {
                h.select_agent(self, &next);
            } else {
                self.sel = Some(next.clone());
            }
        }
        if let Some(h) = self.hooks.focus.clone() {
            h.show_focus(self, &next);
        }
    }

    /// Port of Go `(v *View) railFilter()` (rail.go).
    pub fn rail_filter(&self) -> Option<Node> {
        let mut parts = Vec::new();
        if !self.goal.is_empty() {
            parts.push(format!("Goal: {}", self.goal));
        }
        if !self.host_only.is_empty() {
            parts.push(format!("Host: {}", self.host_only));
        }
        if !self.op_only.is_empty() {
            if let Some(o) = find_operator(&self.set, &self.op_only) {
                parts.push(format!("Operator: {}", o.name));
            }
        }
        if parts.is_empty() {
            return None;
        }
        let text = parts.join(", ");
        Some(
            panel()
                .h(40.0)
                .bg("$panel")
                .radius(8.0)
                .no_fade()
                .kids([hstack()
                    .gap(8.0)
                    .align(Align::Center)
                    .anchor(A {
                        left: px(12.0),
                        right: px(8.0),
                        center_y: px(0.0),
                        ..A::default()
                    })
                    .kids([
                        icon(IC_LAYERS, 12.0, "$inkFaint"),
                        label(&text)
                            .font_size(12.0)
                            .color("$inkDim")
                            .fill(1.0)
                            .tip(&text),
                        button("Show all")
                            .tip("Clear the filter and list every session")
                            .on_click(self.cb(View::clear_filter)),
                    ])]),
        )
    }

    /// Port of Go `(v *View) clearFilter()` (rail.go).
    pub fn clear_filter(&mut self) {
        self.goal.clear();
        self.project.clear();
        self.host_only.clear();
        self.op_only.clear();
        if let Some(h) = self.hooks.wall.clone() {
            h.layout_wall(self);
        }
    }
}

pub fn last_active(snap: &Snapshot) -> GoTime {
    if !snap.turn_from.is_zero() {
        return snap.turn_from;
    }
    if let Some(last) = snap.entries.last() {
        if !last.at.is_zero() {
            return last.at;
        }
    }
    snap.meta.created
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;

    fn dummy_agent(title: &str) -> Arc<Agent> {
        Agent::detached(Meta {
            title: title.to_string(),
            ..Default::default()
        })
    }

    #[test]
    fn j_and_k_in_the_session_list_reach_the_dispatcher_row() {
        let d = dummy_agent("dispatcher");
        let one = dummy_agent("Ford");
        let two = dummy_agent("Zaphod");
        let sessions = vec![one.clone(), two.clone()];
        let steps = [
            (&one, -1, &d),
            (&d, 1, &one),
            (&d, -1, &two),
            (&two, 1, &d),
            (&one, 1, &two),
        ];
        for (from, dir, want) in steps {
            let got = rail_step(&d, &sessions, from, dir).expect("expected target");
            assert!(
                Arc::ptr_eq(&got, want),
                "from {} by {}: got {}, want {}",
                from.meta().title,
                dir,
                got.meta().title,
                want.meta().title
            );
        }
        assert!(rail_step(&d, &sessions, &dummy_agent("other"), 1).is_none());
    }

    #[test]
    fn removing_the_open_session_opens_its_neighbour_in_the_session_list() {
        let d = dummy_agent("dispatcher");
        let one = dummy_agent("Ford");
        let two = dummy_agent("Zaphod");
        let three = dummy_agent("Trillian");
        let cases: Vec<(Vec<Arc<Agent>>, Arc<Agent>, Arc<Agent>)> = vec![
            (vec![one.clone(), two.clone(), three.clone()], two.clone(), three.clone()),
            (vec![one.clone(), two.clone(), three.clone()], three.clone(), two.clone()),
            (vec![one.clone(), two.clone(), three.clone()], one.clone(), two.clone()),
            (vec![one.clone()], one.clone(), d.clone()),
        ];
        for (sessions, removed, want) in cases {
            let got = after_removal(&d, &sessions, &removed);
            assert!(
                Arc::ptr_eq(&got, &want),
                "removing {}: got {}, want {}",
                removed.meta().title,
                got.meta().title,
                want.meta().title
            );
        }
    }

    #[test]
    fn rail_order() {
        let now = GoTime::now();
        let agents: Vec<Arc<Agent>> = (0..7).map(|i| dummy_agent(&format!("a{i}"))).collect();
        let keys: HashMap<u64, SessionKey> = [
            (
                agents[0].uid,
                SessionKey {
                    group: "done".into(),
                    project: "a".into(),
                    finished: GoTime(now.0 - ChronoDuration::minutes(3)),
                },
            ),
            (
                agents[1].uid,
                SessionKey {
                    group: "work".into(),
                    project: "b".into(),
                    finished: GoTime::zero(),
                },
            ),
            (
                agents[2].uid,
                SessionKey {
                    group: "done".into(),
                    project: "b".into(),
                    finished: GoTime(now.0 - ChronoDuration::minutes(2)),
                },
            ),
            (
                agents[3].uid,
                SessionKey {
                    group: "need".into(),
                    project: "b".into(),
                    finished: GoTime::zero(),
                },
            ),
            (
                agents[4].uid,
                SessionKey {
                    group: "work".into(),
                    project: "a".into(),
                    finished: GoTime::zero(),
                },
            ),
            (
                agents[5].uid,
                SessionKey {
                    group: "done".into(),
                    project: "a".into(),
                    finished: GoTime(now.0 - ChronoDuration::minutes(1)),
                },
            ),
            (
                agents[6].uid,
                SessionKey {
                    group: "wait".into(),
                    project: "b".into(),
                    finished: GoTime::zero(),
                },
            ),
        ]
        .into_iter()
        .collect();
        let name: HashMap<u64, usize> = agents.iter().enumerate().map(|(i, a)| (a.uid, i)).collect();

        let check = |by_project: bool, want: &[usize]| {
            let ordered = order_sessions(&agents, |a| keys[&a.uid].clone(), by_project);
            let got: Vec<usize> = ordered.iter().map(|a| name[&a.uid]).collect();
            assert_eq!(got, want, "by_project={by_project}");
        };
        check(false, &[3, 1, 4, 6, 5, 2, 0]);
        check(true, &[3, 1, 6, 4, 5, 0, 2]);
    }

    #[test]
    fn rail_heads_test() {
        let keys = vec![
            SessionKey { group: "need".into(), project: "magrathea".into(), finished: GoTime::zero() },
            SessionKey { group: "work".into(), project: "magrathea".into(), finished: GoTime::zero() },
            SessionKey { group: "bg".into(), project: "vogsphere".into(), finished: GoTime::zero() },
            SessionKey { group: "done".into(), project: "vogsphere".into(), finished: GoTime::zero() },
        ];
        let want = vec![
            RailHead { section: "Needs you".into(), project: "magrathea".into() },
            RailHead { section: "Working".into(), project: "magrathea".into() },
            RailHead { section: "".into(), project: "vogsphere".into() },
            RailHead { section: "Done".into(), project: "vogsphere".into() },
        ];
        assert_eq!(rail_heads(&keys, true), want);

        let want = vec![
            RailHead { section: "Needs you".into(), project: "".into() },
            RailHead { section: "Working".into(), project: "".into() },
            RailHead { section: "".into(), project: "".into() },
            RailHead { section: "Done".into(), project: "".into() },
        ];
        assert_eq!(rail_heads(&keys, false), want);

        let one = vec![
            SessionKey { group: "work".into(), project: "magrathea".into(), finished: GoTime::zero() },
            SessionKey { group: "wait".into(), project: "vogsphere".into(), finished: GoTime::zero() },
        ];
        let want = vec![
            RailHead { section: "".into(), project: "magrathea".into() },
            RailHead { section: "".into(), project: "vogsphere".into() },
        ];
        assert_eq!(rail_heads(&one, true), want);
    }
}
