//! Port of wall.go: the main session wall, inbox cards/rows, goal chips, sorting and filtering,
//! keyboard shortcuts, command palette, empty state, confirmation dialogs, and `WallHooksImpl`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use caution::gfx::FontOpts;
use caution::{
    button, dialog, glass, grid, hstack, label, panel, px, scroll, text_field, vstack, Align,
    ContextItem, GridCol, Node, A,
};
use sb_core::providers::{agents_here, goos, install_command, provider_name, PROVIDERS};
use sb_core::reflect::reflect_note;
use sb_core::style::theme_names;
use sb_core::time::GoTime;
use sb_core::traits::HostState;
use sb_core::ui_data::UI_GROUPS;
use sb_core::{Agent, Hub, Meta, Settings, Snapshot, State};
use sb_platform::MOD_KEY;

use crate::icons::{
    agent_icon, state_icon, IC_ALERT, IC_ARCHIVE, IC_CHECK, IC_CIRCLE, IC_COPY, IC_FAIL,
    IC_FILTER, IC_FOLDER, IC_HAND, IC_KEYS, IC_LAYERS, IC_PAUSE, IC_PLUS, IC_RETRY, IC_SEARCH,
    IC_SEND, IC_SETTINGS, IC_SPARKLES, IC_TARGET,
};
use crate::measure::{drawn_w, icon, icon_button, icon_w, kbd, text_w};
use crate::newbar::short_path_on;
use crate::tile::{agent_answer, agent_interrupt, agent_stop, go_base, Tile};
use crate::view::{
    clip, fill, grid_cols, set_kids, GoalChip, Section, SessionKey, Spend, View, WallHooks,
    WallSlot, GAP, MOD_LABEL, SHIFT_LABEL, WALL_PAD, WALL_PARK_H,
};

#[cfg(target_os = "macos")]
pub const BACKSPACE_LABEL: &str = "⌫";
#[cfg(not(target_os = "macos"))]
pub const BACKSPACE_LABEL: &str = "Backspace";

pub const STATE_ORDER: [&str; 8] = ["need", "work", "bg", "wait", "fail", "int", "done", "ended"];

pub const EMPTY_W: f64 = 480.0;
pub const EMPTY_PAD: f64 = 24.0;
pub const EMPTY_ICON_H: f64 = 56.0;
pub const EMPTY_LEAD: &str =
    "Start one yourself, or give the dispatcher a goal and it starts the sessions for you.";

/// Port of Go `stateWords`.
pub fn state_word(k: &str) -> &'static str {
    match k {
        "need" => "Needs you",
        "work" => "Working",
        "bg" => "Background work",
        "wait" => "Waiting for limit",
        "fail" => "Failed",
        "int" => "Interrupted",
        "done" => "Done",
        "ended" => "Ended",
        _ => "",
    }
}

/// Port of Go `stateHelp`.
pub fn state_help(k: &str) -> &'static str {
    match k {
        "bg" => "Its turn is over, but helpers or commands it started are still running. Each one wakes it when it finishes.",
        "wait" => "A usage limit stopped its turn. Switchboard resumes it when the limit resets.",
        "ended" => "You or the dispatcher stopped it. A message picks it up again.",
        _ => "",
    }
}

/// Port of Go `groupOf(s State) string`.
pub fn group_of(s: State) -> &'static str {
    match s {
        State::NeedsYou => "need",
        State::Working | State::Starting => "work",
        State::Done => "done",
        State::Failed => "fail",
        State::Interrupted => "int",
        State::Waiting => "wait",
        State::Background => "bg",
        State::Ended => "ended",
    }
}

/// Port of Go `miniGroup(g string) bool`.
pub fn mini_group(g: &str) -> bool {
    g == "done" || g == "ended"
}

/// Port of Go `railSection(group string) int`.
pub fn rail_section(group: &str) -> i32 {
    match group {
        "need" => 0,
        "done" => 2,
        "ended" => 3,
        _ => 1,
    }
}

/// Port of Go `projectOf(m Meta) string` (project.go).
pub fn project_of(m: &Meta) -> String {
    let mut name = if !m.repo.is_empty() {
        go_base(&m.repo)
    } else {
        go_base(&m.cwd)
    };
    if !m.host.is_empty() {
        name.push_str(" (");
        name.push_str(&m.host);
        name.push(')');
    }
    name
}

/// Port of Go `Snapshot.lastActive()`.
pub fn snapshot_last_active(s: &Snapshot) -> GoTime {
    for e in s.entries.iter().rev() {
        if !e.at.is_zero() {
            return e.at;
        }
    }
    if !s.last_at.is_zero() {
        return s.last_at;
    }
    s.meta.created
}

/// Port of Go `orderSessions(list, key, byProject)`.
pub fn order_sessions(
    list: &[Arc<Agent>],
    key: impl Fn(&Arc<Agent>) -> SessionKey,
    by_project: bool,
) -> Vec<Arc<Agent>> {
    let mut keys: HashMap<u64, SessionKey> = HashMap::with_capacity(list.len());
    for a in list {
        keys.insert(a.uid, key(a));
    }
    let state_idx = |g: &str| STATE_ORDER.iter().position(|&x| x == g).unwrap_or(99);
    let mut out = list.to_vec();
    out.sort_by(|x, y| {
        let kx = &keys[&x.uid];
        let ky = &keys[&y.uid];
        let c = state_idx(&kx.group).cmp(&state_idx(&ky.group));
        if c != std::cmp::Ordering::Equal || kx.group != "done" {
            return c;
        }
        ky.finished.cmp(&kx.finished)
    });
    if !by_project {
        return out;
    }
    let mut rank: HashMap<(i32, String), usize> = HashMap::new();
    for (i, a) in out.iter().enumerate() {
        let k = &keys[&a.uid];
        let p = (rail_section(&k.group), k.project.clone());
        rank.entry(p).or_insert(i);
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

/// Port of Go `hints(hs [][2]string)`.
pub fn hints(hs: &[(&str, &str)]) -> Node {
    let row = hstack().gap(12.0).align(Align::Center);
    for (k, desc) in hs {
        row.add(
            hstack()
                .gap(5.0)
                .align(Align::Center)
                .kids([kbd(k), label(*desc).font_size(11.0).color("$inkFaint")]),
        );
    }
    row
}

/// Port of Go `wrapChips(widths, avail, gap)`.
pub fn wrap_chips(widths: &[f64], avail: f64, gap: f64) -> Vec<[usize; 2]> {
    let mut rows = Vec::new();
    let mut start = 0usize;
    let mut used = 0.0;
    for (i, &w) in widths.iter().enumerate() {
        if i > start && used + gap + w > avail {
            rows.push([start, i]);
            start = i;
            used = 0.0;
        }
        if i > start {
            used += gap;
        }
        used += w;
    }
    if start < widths.len() {
        rows.push([start, widths.len()]);
    }
    rows
}

/// Port of Go `fuzzy(s, q)` (subsequence match).
pub fn fuzzy(s: &str, q: &str) -> bool {
    let qb = q.as_bytes();
    let mut i = 0usize;
    for ch in s.chars() {
        if i < qb.len() && (ch as u32) <= 0xff && (ch as u8) == qb[i] {
            i += 1;
        }
    }
    i == qb.len()
}

/// Port of Go `searchWords` (search.go).
pub fn search_words(q: &str) -> Vec<String> {
    q.to_lowercase()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

/// Port of Go `searchSession` (search.go).
pub fn search_session(s: &Snapshot, words: &[String]) -> bool {
    if words.is_empty() {
        return false;
    }
    let mut hay = format!(
        "{} {} {} {} {}",
        s.meta.title, s.meta.goal, s.meta.cwd, s.meta.repo, s.meta.prompt
    )
    .to_lowercase();
    for e in &s.entries {
        hay.push(' ');
        hay.push_str(&e.text.to_lowercase());
    }
    words.iter().all(|w| hay.contains(w.as_str()))
}

/// Port of Go `filterPick` (project.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilterPick {
    pub title: String,
    pub project: String,
    pub op: String,
    pub checked: bool,
    pub sep: bool,
    pub is_op: bool,
}

/// Port of Go `filterPicks` (project.go).
pub fn filter_picks(
    projects: &[String],
    ops: &[sb_core::Operator],
    project: &str,
    op: &str,
) -> Vec<FilterPick> {
    let mut out = Vec::new();
    if projects.len() >= 2 {
        out.push(FilterPick {
            title: "All projects".into(),
            checked: project.is_empty(),
            ..Default::default()
        });
        for p in projects {
            out.push(FilterPick {
                title: p.clone(),
                project: p.clone(),
                checked: p == project,
                ..Default::default()
            });
        }
    }
    if !ops.is_empty() {
        if !out.is_empty() {
            out.push(FilterPick {
                sep: true,
                ..Default::default()
            });
        }
        out.push(FilterPick {
            title: "All operators".into(),
            is_op: true,
            checked: op.is_empty(),
            ..Default::default()
        });
        for o in ops {
            out.push(FilterPick {
                title: o.name.clone(),
                op: o.id.clone(),
                is_op: true,
                checked: o.id == op,
                ..Default::default()
            });
        }
    }
    out
}

/// Port of Go `filterLabel` (project.go).
pub fn filter_label(picks: &[FilterPick]) -> String {
    picks
        .iter()
        .filter(|p| p.checked && (!p.project.is_empty() || !p.op.is_empty()))
        .map(|p| p.title.as_str())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Port of Go `goalRow`.
#[derive(Clone, Debug, Default)]
pub struct GoalRow {
    pub name: String,
    pub states: Vec<State>,
    pub titles: Vec<String>,
    pub cost: Spend,
}

/// Port of Go `paletteItem`.
#[derive(Clone)]
pub struct PaletteItem {
    pub label: String,
    pub hint: String,
    pub glyph: String,
    pub run: Rc<dyn Fn()>,
    pub group: String,
}

/// Port of Go `removeFacts`.
#[derive(Clone, Debug, Default)]
pub struct RemoveFacts {
    pub top: String,
    pub left: String,
    pub left_err: Option<String>,
    pub unfetched: String,
    pub heir: String,
}

fn hub_goal_done(hub: &Hub, name: &str) -> bool {
    !name.is_empty() && hub.mu.lock().done_goals.contains_key(name)
}

fn hub_goal_sessions(hub: &Hub, name: &str) -> Vec<Arc<Agent>> {
    hub.agents()
        .into_iter()
        .filter(|a| a.snapshot().meta.goal == name)
        .collect()
}

fn hub_set_goal_done(hub: &Arc<Hub>, name: &str, done: bool) {
    {
        let mut inner = hub.mu.lock();
        if done {
            inner.done_goals.insert(name.to_string(), GoTime::now());
        } else {
            inner.done_goals.remove(name);
        }
    }
    hub.save();
    hub.each(|v| v.goals_changed());
}

fn hub_remove_agent(hub: &Arc<Hub>, a: &Arc<Agent>) {
    agent_stop(a);
    {
        let mut inner = hub.mu.lock();
        inner.agents.retain(|x| !Arc::ptr_eq(x, a));
        inner.archived.retain(|x| !Arc::ptr_eq(x, a));
    }
    hub.save();
    hub.each(|v| v.agent_removed(a));
}

fn hub_remove_goal(hub: &Arc<Hub>, name: &str) {
    let sessions = hub_goal_sessions(hub, name);
    for a in sessions {
        hub_remove_agent(hub, &a);
    }
    {
        hub.mu.lock().done_goals.remove(name);
    }
    hub.save();
    hub.each(|v| v.goals_changed());
}

fn goal_chip_set(
    c: &mut GoalChip,
    tip: &str,
    count: &str,
    cost: &str,
    border: &str,
    w: f64,
    need: bool,
) {
    if c.tip != tip {
        c.glass.tip(tip);
        c.tip = tip.to_string();
    }
    if c.text != count {
        c.count.set_text(count);
        c.text = count.to_string();
    }
    if c.border != border {
        c.node.border(border, 1.0);
        c.border = border.to_string();
    }
    if c.w != w {
        c.node.w(w);
        c.w = w;
    }
    if c.cost_text != cost {
        c.cost.set_text(cost);
        c.cost_text = cost.to_string();
    }
    let mut kids = c.lead.clone();
    if !cost.is_empty() {
        kids.push(c.cost.clone());
    }
    if need {
        kids.push(c.hand.clone());
    }
    set_kids(&c.row, &kids);
}

fn shortcuts_hint(open: impl Fn() + 'static) -> Node {
    panel()
        .w(28.0)
        .h(28.0)
        .radius(7.0)
        .bg("$panelAlt")
        .border("$edgeSoft", 1.0)
        .kids([
            icon(IC_KEYS, 14.0, "$inkDim").anchor(A {
                center_x: px(0.0),
                center_y: px(0.0),
                ..A::default()
            }),
            glass()
                .anchor(fill())
                .tip("Keyboard shortcuts (?)")
                .on_pick(move |_, _, _| open()),
        ])
}

impl View {
    /// Port of Go `(v *View) buildWall() *caution.Node`.
    pub fn build_wall(&mut self) -> Node {
        let wall_park = panel().h(WALL_PARK_H);
        let goals = vstack().gap(8.0).align(Align::Start);
        self.wall_park = Some(wall_park);
        self.goals = Some(goals);
        self.goal_chips.clear();
        self.goal_lines.clear();
        let notes_slot = WallSlot::new();
        let goals_slot = WallSlot::new();
        let filter_slot = WallSlot {
            box_: vstack().gap(16.0).align(Align::Stretch),
            gap: panel().h(0.0),
        };
        self.sections.clear();

        let allow_k = format!("A  {MOD_LABEL}Y");
        let deny_k = format!("D  {SHIFT_LABEL}{MOD_LABEL}D");
        let always_k = format!("{SHIFT_LABEL}A  {SHIFT_LABEL}{MOD_LABEL}Y");
        let next_k = format!("{MOD_LABEL}J");

        for &key in &UI_GROUPS {
            let title = state_word(key);
            let inbox = key == "need";
            let count = label("").font_size(11.0).weight(600).color("$inkFaint");
            let head = hstack().gap(8.0).align(Align::Center).kids([
                label(title.to_uppercase())
                    .font_size(11.0)
                    .weight(650)
                    .color("$inkDim"),
                count.clone(),
                panel().fill(1.0),
            ]);
            let help = state_help(key);
            if !help.is_empty() {
                head.tip(help);
            }
            if inbox {
                head.add(hints(&[
                    (&allow_k, "allow"),
                    (&deny_k, "deny"),
                    (&always_k, "always"),
                    (&next_k, "next"),
                    ("Enter", "open"),
                ]));
            }
            let (body, more, more_text) = if inbox {
                let b = vstack().gap(8.0).align(Align::Stretch);
                let mt = label("").font_size(13.0).color("$inkDim");
                let next_cb = self.cb(View::next_waiting);
                let m = panel()
                    .h(40.0)
                    .bg("$panel")
                    .radius(10.0)
                    .border("$edgeSoft", 1.0)
                    .kids([
                        glass()
                            .hover_fill("$hover")
                            .anchor(fill())
                            .on_pick(move |_, _, _| next_cb()),
                        hstack()
                            .gap(8.0)
                            .align(Align::Center)
                            .anchor(A {
                                left: px(16.0),
                                center_y: px(0.0),
                                ..A::default()
                            })
                            .kids([mt.clone(), kbd(&next_k)]),
                    ]);
                (b, Some(m), Some(mt))
            } else if mini_group(key) {
                (
                    grid(grid_cols(self.cols + 1)).col_gap(10.0).row_gap(10.0),
                    None,
                    None,
                )
            } else {
                (
                    grid(grid_cols(self.cols)).col_gap(GAP).row_gap(GAP),
                    None,
                    None,
                )
            };
            let node = vstack()
                .gap(10.0)
                .align(Align::Stretch)
                .kids([head.clone(), body.clone()]);
            self.sections.push(Section {
                key: key.to_string(),
                title: title.to_string(),
                head,
                body,
                count,
                node,
                more,
                more_text,
                slot: WallSlot::new(),
                inbox,
                shown: false,
            });
        }

        let wall_stack = vstack()
            .pad(WALL_PAD)
            .gap(0.0)
            .align(Align::Stretch)
            .anchor(A {
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                ..A::default()
            })
            .kids([
                filter_slot.box_.clone(),
                notes_slot.box_.clone(),
                goals_slot.box_.clone(),
            ]);
        for s in &self.sections {
            wall_stack.add(s.slot.box_.clone());
        }
        self.filter_slot = Some(filter_slot);
        self.notes_slot = Some(notes_slot);
        self.goals_slot = Some(goals_slot);
        self.wall_stack = Some(wall_stack.clone());
        wall_stack
    }

    /// Port of Go `(v *View) fillWall(notes []*caution.Node)`.
    pub fn fill_wall(&mut self, notes: &[Node]) {
        let (Some(filter_slot), Some(notes_slot), Some(goals_slot)) = (
            self.filter_slot.clone(),
            self.notes_slot.clone(),
            self.goals_slot.clone(),
        ) else {
            return;
        };
        let mut slots = vec![filter_slot, notes_slot, goals_slot];
        let mut content: Vec<Vec<Node>> = vec![Vec::new(), notes.to_vec(), Vec::new()];
        if let Some(f) = self.filter_row_wall(false) {
            content[0].push(f);
        }
        if let Some(goals) = &self.goals {
            if !goals.children().is_empty() {
                content[2].push(goals.clone());
            }
        }
        for s in &self.sections {
            slots.push(s.slot.clone());
            if s.shown {
                content.push(vec![s.node.clone()]);
            } else {
                content.push(Vec::new());
            }
        }
        let last = content
            .iter()
            .enumerate()
            .rev()
            .find(|(_, c)| !c.is_empty())
            .map(|(i, _)| i);
        for (i, sl) in slots.iter().enumerate() {
            let mut kids = content[i].clone();
            if !kids.is_empty() && last.is_some_and(|l| i < l) {
                kids.push(sl.gap.clone());
            }
            set_kids(&sl.box_, &kids);
        }
    }

    /// Port of Go `(v *View) display() []*Agent`.
    pub fn display(&self) -> Vec<Arc<Agent>> {
        let mut out = Vec::new();
        for a in &self.order {
            let Some(t_rc) = self.tiles.get::<Tile>(&a.uid) else {
                continue;
            };
            let t = t_rc.borrow();
            let m = &t.snap.meta;
            let goal_ok = self.goal.is_empty() || m.goal == self.goal;
            let done_ok = m.goal == self.goal || !hub_goal_done(&self.hub, &m.goal);
            let proj_ok = self.project.is_empty() || project_of(m) == self.project;
            let host_ok =
                self.host_only.is_empty() || self.hub.hosts().host_label(&m.host) == self.host_only;
            let op_ok = self.op_only.is_empty() || m.operator == self.op_only;
            if goal_ok && done_ok && proj_ok && host_ok && op_ok {
                out.push(a.clone());
            }
        }
        order_sessions(&out, |a| self.session_key(a), false)
    }

    /// Wall-side tile creation called by `WallHooksImpl::add_tile` (from `View::add_tile`).
    pub fn add_wall_tile(&mut self, a: &Arc<Agent>) {
        if self.tiles.contains_key(&a.uid) {
            return;
        }
        let mut tl = Tile::new(self, a.clone());
        tl.update(self, a.snapshot());
        self.tiles.insert(a.uid, tl);
        if !self.order.iter().any(|x| Arc::ptr_eq(x, a)) {
            self.order.push(a.clone());
        }
        self.sync_projects();
        self.sync_operators();
    }

    /// Port of Go `(v *View) updateTile(a, snap)`.
    pub fn update_tile(&mut self, a: &Arc<Agent>, snap: &Snapshot) {
        if let Some(t_rc) = self.tiles.get::<Tile>(&a.uid) {
            let prev = t_rc.borrow().state;
            t_rc.borrow_mut().update(self, snap.clone());
            if prev != Some(snap.state) {
                self.layout_wall();
            }
        }
        self.sync_idle();
    }

    /// Port of Go `(v *View) layoutWall()`.
    pub fn layout_wall(&mut self) {
        if !self.goal.is_empty() && !self.done_filter && hub_goal_done(&self.hub, &self.goal) {
            self.goal.clear();
        }
        let disp = self.display();
        self.shown = disp.clone();
        self.ui_cur = None;
        let mut ui_tiles: HashMap<u64, Node> = HashMap::new();
        let mut notes: Vec<Node> = Vec::new();
        if self.ui_active() {
            let cur = self.ui_now();
            self.ui_cur = Some(cur.clone());
            if self.ui_slot("tile").is_some() {
                let mut first_err = String::new();
                for a in &disp {
                    match self.ui_render_session("tile", &cur, a) {
                        Ok(out) => {
                            ui_tiles.insert(a.uid, out);
                        }
                        Err(e) => {
                            if first_err.is_empty() {
                                first_err = e.to_string();
                            }
                        }
                    }
                }
                if !first_err.is_empty() {
                    let ui_name = self.ui.as_ref().map(|u| u.name.as_str()).unwrap_or("");
                    notes.push(crate::ui_slots::ui_notice(ui_name, "tile", &first_err));
                }
            }
        }
        self.layout_goals();

        let waiting = disp
            .iter()
            .filter(|a| {
                self.tiles
                    .get::<Tile>(&a.uid)
                    .and_then(|t| t.borrow().state)
                    .is_some_and(|st| group_of(st) == "need")
            })
            .count();

        let mut bodies: Vec<Vec<Node>> = Vec::with_capacity(self.sections.len());
        for s in &mut self.sections {
            let mut n = 0usize;
            let mut kids = Vec::new();
            for a in &disp {
                let Some(t_rc) = self.tiles.get::<Tile>(&a.uid) else {
                    continue;
                };
                let t = t_rc.borrow();
                let st = t.state.unwrap_or(State::Ended);
                if group_of(st) != s.key {
                    continue;
                }
                n += 1;
                if s.inbox && n > 5 {
                    continue;
                }
                if s.inbox && waiting > 3 {
                    if let Some(row) = &t.row {
                        kids.push(row.clone());
                        continue;
                    }
                }
                if s.inbox {
                    if let Some(card) = &t.card {
                        kids.push(card.clone());
                        continue;
                    }
                }
                if let Some(custom) = ui_tiles.get(&a.uid) {
                    kids.push(custom.clone());
                } else if mini_group(&s.key) {
                    kids.push(t.mini.clone());
                } else {
                    kids.push(t.node.clone());
                }
            }
            if s.inbox && n > 5 {
                if let Some(mt) = &s.more_text {
                    mt.set_text(format!("{} more waiting", n - 5));
                }
                if let Some(m) = &s.more {
                    kids.push(m.clone());
                }
            }
            s.shown = n > 0;
            if s.shown {
                s.count.set_text(n.to_string());
            }
            bodies.push(kids);
        }

        for (i, s) in self.sections.iter().enumerate() {
            if !bodies[i].is_empty() && s.node.parent().is_none() {
                if let Some(park) = &self.wall_park {
                    park.add(s.node.clone());
                }
            }
            for k in &bodies[i] {
                if k.parent().as_ref() != Some(&s.body) {
                    s.body.add(k.clone());
                }
            }
        }
        for (i, s) in self.sections.iter().enumerate() {
            set_kids(&s.body, &bodies[i]);
        }
        if let Some(sel) = &self.sel {
            if !self.tiles.contains_key(&sel.uid) {
                self.sel = None;
            }
        }
        self.mark_target();
        self.fill_wall(&notes);

        if let Some(field) = &self.field {
            if disp.is_empty() && self.order.is_empty() {
                if let Some(empty) = &self.empty {
                    set_kids(field, &[empty.clone()]);
                }
            } else if let Some(wall) = &self.wall {
                set_kids(field, &[wall.clone()]);
            }
        }
        self.layout_rail();
    }

    /// Port of Go `(v *View) markTarget()`.
    pub fn mark_target(&self) {
        let mut first = true;
        for a in &self.shown {
            let Some(t_rc) = self.tiles.get::<Tile>(&a.uid) else {
                continue;
            };
            let has_inbox = {
                let t = t_rc.borrow();
                t.card.is_some() || t.row.is_some()
            };
            if !has_inbox {
                continue;
            }
            let is_sel = match &self.sel {
                None => first,
                Some(s) => Arc::ptr_eq(s, a),
            };
            t_rc.borrow_mut().set_target(self, is_sel);
            first = false;
        }
    }

    /// Port of Go `(v *View) goalRows() (open, done []*goalRow)`.
    pub fn goal_rows(&self) -> (Vec<GoalRow>, Vec<GoalRow>) {
        let mut by_name: BTreeMap<String, GoalRow> = BTreeMap::new();
        for a in &self.order {
            let Some(t_rc) = self.tiles.get::<Tile>(&a.uid) else {
                continue;
            };
            let t = t_rc.borrow();
            if t.snap.meta.goal.is_empty() {
                continue;
            }
            let g = by_name
                .entry(t.snap.meta.goal.clone())
                .or_insert_with(|| GoalRow {
                    name: t.snap.meta.goal.clone(),
                    ..Default::default()
                });
            g.states.push(t.state.unwrap_or(State::Ended));
            g.titles.push(clip(&t.snap.meta.title, 18));
            g.cost.add(&t.snap);
        }
        let mut open = Vec::new();
        let mut done = Vec::new();
        for (name, row) in by_name {
            if hub_goal_done(&self.hub, &name) {
                done.push(row);
            } else {
                open.push(row);
            }
        }
        (open, done)
    }

    /// Port of Go `(v *View) goalsWidth() float64`.
    pub fn goals_width(&self) -> f64 {
        let w = self.s.as_ref().map(|s| s.viewport().0).unwrap_or(1440.0);
        w - 2.0 * WALL_PAD
    }

    /// Port of Go `(v *View) layoutGoals()`.
    pub fn layout_goals(&mut self) {
        if self.goals.is_none() {
            return;
        }
        let (open, done) = self.goal_rows();
        let mut was = std::mem::take(&mut self.goal_chips);
        let mut chips: Vec<Node> = Vec::new();
        let mut widths: Vec<f64> = Vec::new();

        for g in &open {
            let name = g.name.clone();
            let need = g.states.iter().filter(|&&st| st == State::NeedsYou).count();
            let (mut tip, border) = if self.goal == name {
                (
                    format!("{name}  ·  Showing only this goal  ·  Esc shows all"),
                    "$accent",
                )
            } else {
                (format!("{name}  ·  Show only this goal"), "$edgeSoft")
            };
            if need > 0 {
                let verb = if need == 1 { "needs" } else { "need" };
                tip.push_str(&format!("  ·  {need} {verb} you"));
            }
            tip.push_str("  ·  Right-click for Goal done or Remove");
            let title = clip(&name, 28);
            let count = g.states.len().to_string();
            let cost = if g.cost.known > 0.0 {
                g.cost.to_string()
            } else {
                String::new()
            };
            let mut w = 12.0
                + icon_w(IC_TARGET, 13.0)
                + 7.0
                + drawn_w(
                    &title,
                    13.0,
                    FontOpts {
                        weight: 620,
                        ..Default::default()
                    },
                )
                + 7.0
                + drawn_w(&count, 12.0, FontOpts::default())
                + 12.0;
            if !cost.is_empty() {
                w += 7.0
                    + drawn_w(
                        &cost,
                        12.0,
                        FontOpts {
                            mono: true,
                            ..Default::default()
                        },
                    );
            }
            if need > 0 {
                w += 7.0 + icon_w(IC_HAND, 12.0);
            }
            let key = format!("open|{name}");
            let mut chip = if let Some(existing) = was.remove(&key) {
                existing
            } else {
                let g_glass = glass().hover_fill("$hover").anchor(fill());
                let count_n = label("").font_size(12.0).color("$inkDim");
                let cost_n = label("").font_size(12.0).mono().color("$inkFaint");
                let hand_n = icon(IC_HAND, 12.0, "$stNeed");
                let lead = vec![
                    icon(IC_TARGET, 13.0, "$accent"),
                    label(&title).font_size(13.0).weight(620),
                    count_n.clone(),
                ];
                let row = hstack()
                    .gap(7.0)
                    .align(Align::Center)
                    .anchor(A {
                        left: px(12.0),
                        center_y: px(0.0),
                        ..A::default()
                    })
                    .kids(lead.clone());
                let name_pick = name.clone();
                let pick_cb = self.cb(move |v| v.filter_goal(&name_pick));
                let name_done = name.clone();
                let done_cb = self.cb(move |v| v.mark_goal_done(&name_done));
                let name_rem = name.clone();
                let rem_cb = self.cb(move |v| v.confirm_remove_goal(&name_rem));
                let node = panel()
                    .h(30.0)
                    .bg("$panel")
                    .radius(15.0)
                    .clips()
                    .kids([
                        g_glass.on_pick(move |_, _, _| pick_cb()),
                        row.clone(),
                    ])
                    .context([
                        ContextItem::new("Goal done", done_cb),
                        ContextItem::new("Remove", rem_cb),
                    ]);
                GoalChip {
                    node,
                    glass: g_glass,
                    row,
                    count: count_n,
                    hand: hand_n,
                    cost: cost_n,
                    lead,
                    tip: String::new(),
                    text: String::new(),
                    border: String::new(),
                    cost_text: String::new(),
                    w: 0.0,
                }
            };
            goal_chip_set(&mut chip, &tip, &count, &cost, border, w, need > 0);
            chips.push(chip.node.clone());
            widths.push(w);
            self.goal_chips.insert(key, chip);
        }

        if self.done_filter && hub_goal_done(&self.hub, &self.goal) {
            let name = self.goal.clone();
            let title = clip(&name, 28);
            let w = 12.0
                + icon_w(IC_CHECK, 13.0)
                + 7.0
                + drawn_w(
                    &title,
                    13.0,
                    FontOpts {
                        weight: 600,
                        ..Default::default()
                    },
                )
                + 12.0;
            let key = format!("filter|{name}");
            let chip = was.remove(&key).unwrap_or_else(|| {
                let g_glass = glass().hover_fill("$hover").anchor(fill());
                let n1 = name.clone();
                let filter_cb = self.cb(move |v| v.filter_goal(&n1));
                let n2 = name.clone();
                let hub_reopen = self.hub.clone();
                let reopen_cb = move || {
                    let h = hub_reopen.clone();
                    let n = n2.clone();
                    std::thread::spawn(move || hub_set_goal_done(&h, &n, false));
                };
                let n3 = name.clone();
                let rem_cb = self.cb(move |v| v.confirm_remove_goal(&n3));
                let row = hstack()
                    .gap(7.0)
                    .align(Align::Center)
                    .anchor(A {
                        left: px(12.0),
                        center_y: px(0.0),
                        ..A::default()
                    })
                    .kids([
                        icon(IC_CHECK, 13.0, "$inkFaint"),
                        label(&title).font_size(13.0).weight(600).color("$inkDim"),
                    ]);
                let node = panel()
                    .h(30.0)
                    .radius(15.0)
                    .border("$accent", 1.0)
                    .w(w)
                    .clips()
                    .kids([
                        g_glass
                            .tip(format!(
                                "{name}  ·  Showing this done goal's sessions  ·  Esc shows all"
                            ))
                            .on_pick(move |_, _, _| filter_cb()),
                        row.clone(),
                    ])
                    .context([
                        ContextItem::new("Reopen", reopen_cb),
                        ContextItem::new("Remove", rem_cb),
                    ]);
                GoalChip {
                    node,
                    glass: g_glass,
                    row,
                    count: label(""),
                    hand: panel(),
                    cost: label(""),
                    lead: Vec::new(),
                    tip: String::new(),
                    text: String::new(),
                    border: String::new(),
                    cost_text: String::new(),
                    w,
                }
            });
            chips.push(chip.node.clone());
            widths.push(w);
            self.goal_chips.insert(key, chip);
        }

        if !done.is_empty() {
            let lbl = if done.len() == 1 {
                "1 done goal".to_string()
            } else {
                format!("{} done goals", done.len())
            };
            let w = 12.0
                + icon_w(IC_CHECK, 13.0)
                + 7.0
                + drawn_w(
                    &lbl,
                    12.0,
                    FontOpts {
                        weight: 600,
                        ..Default::default()
                    },
                )
                + 12.0;
            let key = format!("done|{lbl}");
            let chip = was.remove(&key).unwrap_or_else(|| {
                let g_glass = glass().hover_fill("$hover").anchor(fill());
                let row = hstack()
                    .gap(7.0)
                    .align(Align::Center)
                    .anchor(A {
                        left: px(12.0),
                        center_y: px(0.0),
                        ..A::default()
                    })
                    .kids([
                        icon(IC_CHECK, 13.0, "$inkDim"),
                        label(&lbl).font_size(12.0).weight(600).color("$inkDim"),
                    ]);
                let node = panel()
                    .h(30.0)
                    .radius(15.0)
                    .border("$edgeSoft", 1.0)
                    .w(w)
                    .clips()
                    .kids([g_glass.tip("Show the done goals"), row.clone()]);
                GoalChip {
                    node,
                    glass: g_glass,
                    row,
                    count: label(""),
                    hand: panel(),
                    cost: label(""),
                    lead: Vec::new(),
                    tip: String::new(),
                    text: String::new(),
                    border: String::new(),
                    cost_text: String::new(),
                    w,
                }
            });
            chips.push(chip.node.clone());
            widths.push(w);
            self.goal_chips.insert(key, chip);
        }

        let arch_n = self.hub.archived().len();
        if arch_n > 0 {
            let lbl = format!("{arch_n} archived");
            let w = 12.0
                + icon_w(IC_ARCHIVE, 13.0)
                + 7.0
                + drawn_w(
                    &lbl,
                    12.0,
                    FontOpts {
                        weight: 600,
                        ..Default::default()
                    },
                )
                + 12.0;
            let key = format!("archived|{lbl}");
            let chip = was.remove(&key).unwrap_or_else(|| {
                let g_glass = glass().hover_fill("$hover").anchor(fill());
                let row = hstack()
                    .gap(7.0)
                    .align(Align::Center)
                    .anchor(A {
                        left: px(12.0),
                        center_y: px(0.0),
                        ..A::default()
                    })
                    .kids([
                        icon(IC_ARCHIVE, 13.0, "$inkDim"),
                        label(&lbl).font_size(12.0).weight(600).color("$inkDim"),
                    ]);
                let node = panel()
                    .h(30.0)
                    .radius(15.0)
                    .border("$edgeSoft", 1.0)
                    .w(w)
                    .clips()
                    .kids([g_glass.tip("Show the archived sessions"), row.clone()]);
                GoalChip {
                    node,
                    glass: g_glass,
                    row,
                    count: label(""),
                    hand: panel(),
                    cost: label(""),
                    lead: Vec::new(),
                    tip: String::new(),
                    text: String::new(),
                    border: String::new(),
                    cost_text: String::new(),
                    w,
                }
            });
            chips.push(chip.node.clone());
            widths.push(w);
            self.goal_chips.insert(key, chip);
        }

        let rows = wrap_chips(&widths, self.goals_width(), 8.0);
        while self.goal_lines.len() < rows.len() {
            self.goal_lines.push(hstack().gap(8.0).align(Align::Center));
        }
        for (i, r) in rows.iter().enumerate() {
            set_kids(&self.goal_lines[i], &chips[r[0]..r[1]]);
        }
        if let Some(goals) = &self.goals {
            set_kids(goals, &self.goal_lines[..rows.len()]);
        }
    }

    pub fn mark_goal_done(&mut self, name: &str) {
        self.confirm_goal_done(name, false);
    }

    /// Port of Go `(v *View) confirmGoalDone(name string, ask bool)`.
    pub fn confirm_goal_done(&mut self, name: &str, ask: bool) {
        let mut live = Vec::new();
        let mut reflecting = Vec::new();
        for a in hub_goal_sessions(&self.hub, name) {
            let s = a.snapshot();
            if matches!(
                s.state,
                State::Working
                    | State::Starting
                    | State::NeedsYou
                    | State::Waiting
                    | State::Background
            ) {
                live.push(s.meta.title.clone());
            }
            if !s.meta.operator.is_empty() && a.mu.lock().refl.is_some() {
                reflecting.push(s.meta.title);
            }
        }
        if live.is_empty() && reflecting.is_empty() && !ask {
            if self.goal == name {
                self.goal.clear();
            }
            let hub = self.hub.clone();
            let n = name.to_string();
            std::thread::spawn(move || hub_set_goal_done(&hub, &n, true));
            return;
        }
        let mut text = if !live.is_empty() {
            let verb = if live.len() == 1 { "has" } else { "have" };
            format!(
                "This stops {}, which {verb} not finished. Their conversations stay, and the goal can be reopened.",
                live.join(", ")
            )
        } else if !reflecting.is_empty() {
            "The goal can be reopened.".to_string()
        } else {
            "Its sessions stay as they are, and the goal can be reopened.".to_string()
        };
        let note = reflect_note(&reflecting);
        if !note.is_empty() {
            text.push(' ');
            text.push_str(&note);
        }
        let name_c = name.to_string();
        let ok_cb = self.cb(move |v| {
            v.close_dialog();
            if v.goal == name_c {
                v.goal.clear();
            }
            let hub = v.hub.clone();
            let n = name_c.clone();
            std::thread::spawn(move || hub_set_goal_done(&hub, &n, true));
        });
        let close_cb = self.cb(View::close_dialog);
        self.show_dialog(dialog(format!("Mark {name} done?")).card_size(460.0, 190.0).kids([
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
                    button("Cancel").on_click(close_cb),
                    button("Mark done").primary().on_click(ok_cb),
                ]),
        ]));
    }

    /// Port of Go `(v *View) confirmRemoveGoal(name string)`.
    pub fn confirm_remove_goal(&mut self, name: &str) {
        let mut titles = Vec::new();
        for a in hub_goal_sessions(&self.hub, name) {
            titles.push(a.snapshot().meta.title);
        }
        let text = format!(
            "This stops and removes {}. Their conversations stay on disk. A worktree goes too when all its work is merged or pushed.",
            titles.join(", ")
        );
        let name_c = name.to_string();
        let ok_cb = self.cb(move |v| {
            v.close_dialog();
            if v.goal == name_c {
                v.goal.clear();
            }
            let hub = v.hub.clone();
            let n = name_c.clone();
            std::thread::spawn(move || hub_remove_goal(&hub, &n));
        });
        let close_cb = self.cb(View::close_dialog);
        self.show_dialog(dialog(format!("Remove {name}?")).card_size(520.0, 240.0).kids([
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
                    button("Cancel").on_click(close_cb),
                    button("Remove goal").primary().on_click(ok_cb),
                ]),
        ]));
    }

    /// Port of Go `(v *View) select_(a *Agent)`.
    pub fn select_agent(&mut self, a: &Arc<Agent>) {
        if let Some(prev) = &self.sel {
            if let Some(t_rc) = self.tiles.get::<Tile>(&prev.uid) {
                t_rc.borrow_mut().set_selected(&self.set, false);
            }
        }
        self.sel = Some(a.clone());
        if let Some(t_rc) = self.tiles.get::<Tile>(&a.uid) {
            let mut t = t_rc.borrow_mut();
            t.set_selected(&self.set, true);
            let st = t.state.unwrap_or(State::Ended);
            if st == State::NeedsYou {
                if let Some(card) = &t.card {
                    card.reveal();
                } else {
                    t.node.reveal();
                }
            } else if mini_group(group_of(st)) {
                t.mini.reveal();
            } else {
                t.node.reveal();
            }
            drop(t);
            if self.ui_active() {
                self.refresh_ui();
            }
        }
        self.mark_target();
    }

    /// Port of Go `(v *View) move(d int)`.
    pub fn move_sel(&mut self, d: i32) {
        if self.focus.is_some() || self.shown.is_empty() {
            return;
        }
        let cur = self
            .sel
            .as_ref()
            .and_then(|sel| self.shown.iter().position(|a| Arc::ptr_eq(a, sel)));
        let n = self.shown.len() as isize;
        let next = match cur {
            None if d > 0 => 0usize,
            None => self.shown.len() - 1,
            Some(i) => ((i as isize + d as isize).rem_euclid(n)) as usize,
        };
        let target = self.shown[next].clone();
        self.select_agent(&target);
    }

    /// Port of Go `(v *View) target() *Agent`.
    pub fn target(&self) -> Option<Arc<Agent>> {
        if let Some(fa) = self.hooks.focus.as_ref().and_then(|h| h.focus_agent(self)) {
            return Some(fa);
        }
        if let Some(sel) = &self.sel {
            return Some(sel.clone());
        }
        for a in &self.shown {
            if self
                .tiles
                .get::<Tile>(&a.uid)
                .is_some_and(|t| t.borrow().state == Some(State::NeedsYou))
            {
                return Some(a.clone());
            }
        }
        None
    }

    /// Port of Go `(v *View) answer(allow, always bool)`.
    pub fn answer(&self, allow: bool, always: bool) {
        let Some(a) = self.target() else { return };
        let s = a.snapshot();
        if s.pending.is_empty()
            || !s.pending[0].questions.is_empty()
            || s.pending[0].tool == "ExitPlanMode"
        {
            return;
        }
        if allow && self.command_hidden(&a) {
            return;
        }
        agent_answer(
            &a,
            &s.pending[0].req_id,
            allow,
            always && s.pending[0].can_always,
            BTreeMap::new(),
        );
    }

    /// Port of Go `(v *View) commandHidden(a *Agent) bool`.
    pub fn command_hidden(&self, a: &Arc<Agent>) -> bool {
        self.tiles
            .get::<Tile>(&a.uid)
            .is_some_and(|t| t.borrow().cmd_hidden())
    }

    /// Port of Go `(v *View) nextWaiting()`.
    pub fn next_waiting(&mut self) {
        let waiting: Vec<Arc<Agent>> = self
            .shown
            .iter()
            .filter(|a| {
                self.tiles
                    .get::<Tile>(&a.uid)
                    .is_some_and(|t| t.borrow().state == Some(State::NeedsYou))
            })
            .cloned()
            .collect();
        if waiting.is_empty() {
            return;
        }
        let mut next = waiting[0].clone();
        if let Some(sel) = &self.sel {
            for (i, a) in waiting.iter().enumerate() {
                if Arc::ptr_eq(a, sel) && i + 1 < waiting.len() {
                    next = waiting[i + 1].clone();
                }
            }
        }
        if let Some(h) = self.hooks.focus.clone() {
            h.close_focus(self);
        }
        self.select_agent(&next);
    }

    /// Port of Go `(v *View) filterGoal(name string)`.
    pub fn filter_goal(&mut self, name: &str) {
        self.done_filter = false;
        if self.goal == name {
            self.goal.clear();
        } else {
            self.goal = name.to_string();
        }
        self.layout_wall();
    }

    /// Port of Go `(v *View) projects() []string` (project.go).
    pub fn projects(&self) -> Vec<String> {
        let mut names = Vec::new();
        for a in &self.order {
            if let Some(t) = self.tiles.get::<Tile>(&a.uid) {
                let p = project_of(&t.borrow().snap.meta);
                if !names.contains(&p) {
                    names.push(p);
                }
            }
        }
        names.sort();
        names
    }

    pub fn sync_projects(&mut self) {
        let names = self.projects();
        if !self.project.is_empty() && !names.contains(&self.project) {
            self.project.clear();
            self.layout_wall();
        }
        if names != self.proj_names {
            self.proj_names = names;
            self.layout_wall();
        }
    }

    pub fn filter_project(&mut self, name: &str) {
        if self.project == name {
            self.project.clear();
        } else {
            self.project = name.to_string();
        }
        self.layout_wall();
    }

    pub fn wall_hosts(&self) -> Vec<String> {
        let mut names = Vec::new();
        for a in &self.order {
            if let Some(t) = self.tiles.get::<Tile>(&a.uid) {
                let h = self.hub.hosts().host_label(&t.borrow().snap.meta.host);
                if !names.contains(&h) {
                    names.push(h);
                }
            }
        }
        names.sort();
        names
    }

    pub fn filter_host(&mut self, name: &str) {
        if self.host_only == name {
            self.host_only.clear();
        } else {
            self.host_only = name.to_string();
        }
        self.layout_wall();
    }

    /// Port of Go `(v *View) filterRow(s *filterSlot, right bool)` (project.go).
    pub fn filter_row_wall(&mut self, rail: bool) -> Option<Node> {
        const FILTER_MAX_W: f64 = 180.0;
        let ops = self.wall_operators();
        let picks = filter_picks(&self.proj_names, &ops, &self.project, &self.op_only);
        if picks.is_empty() {
            return None;
        }
        let key = format!("{picks:?}");
        {
            let slot = if rail { &self.rail_filt } else { &self.wall_filt };
            if slot.key == key {
                if let Some(r) = &slot.row {
                    return Some(r.clone());
                }
            }
        }
        let lbl = filter_label(&picks);
        let mut items = Vec::with_capacity(picks.len());
        for p in &picks {
            if p.sep {
                items.push(ContextItem::sep());
                continue;
            }
            let is_op = p.is_op;
            let op_id = p.op.clone();
            let proj = p.project.clone();
            let cb = self.cb(move |v| {
                if is_op {
                    v.op_only = op_id.clone();
                } else {
                    v.project = proj.clone();
                }
                v.layout_wall();
            });
            items.push(ContextItem::new(&p.title, cb).checked(p.checked));
        }
        let (w, border, color, tip) = if !lbl.is_empty() {
            (
                (text_w(&lbl, 12.0, false) + 50.0).min(FILTER_MAX_W),
                "$accent",
                "$accent",
                format!("Filtered to {lbl}"),
            )
        } else {
            let tip = if self.proj_names.len() < 2 {
                "Filter sessions by operator".to_string()
            } else {
                "Filter sessions by project".to_string()
            };
            (30.0, "$edgeSoft", "$inkFaint", tip)
        };
        let b = panel()
            .w(w)
            .h(26.0)
            .bg("$panelAlt")
            .radius(6.0)
            .border(border, 1.0)
            .tip(tip)
            .pop_menu(items)
            .kids([icon(IC_FILTER, 13.0, color).anchor(A {
                left: px(8.0),
                center_y: px(0.0),
                ..A::default()
            })]);
        if !lbl.is_empty() {
            b.add(
                label(&lbl)
                    .font_size(12.0)
                    .color("$inkDim")
                    .single_line()
                    .anchor(A {
                        left: px(28.0),
                        right: px(10.0),
                        center_y: px(0.0),
                        ..A::default()
                    }),
            );
        }
        let slot = if rail {
            &mut self.rail_filt
        } else {
            &mut self.wall_filt
        };
        let row = slot
            .row
            .get_or_insert_with(|| hstack().align(Align::Center))
            .clone();
        if rail {
            row.clear().kids([panel().fill(1.0), b]);
        } else {
            row.clear().kids([b, panel().fill(1.0)]);
        }
        slot.key = key;
        Some(row)
    }

    /// Port of Go `(v *View) bindKeys()`.
    pub fn bind_wall_keys(&mut self) {
        let Some(s) = self.s.clone() else { return };
        let on = |combo: &str, f: Box<dyn Fn(&mut View) + 'static>| {
            let me = self.weak();
            let _ = s.on_key(combo, move || {
                if let Some(v_rc) = me.upgrade() {
                    let mut v = v_rc.borrow_mut();
                    if v.tour.is_none() {
                        f(&mut v);
                    }
                }
            });
        };
        on(
            &format!("{MOD_KEY}+0"),
            Box::new(|v| {
                if let Some(h) = v.hooks.focus.clone() {
                    h.close_focus(v);
                }
            }),
        );
        on(&format!("{MOD_KEY}+n"), Box::new(View::open_new));
        on(&format!("{MOD_KEY}+k"), Box::new(View::open_palette));
        on(&format!("{MOD_KEY}+j"), Box::new(View::next_waiting));
        on(
            &format!("{MOD_KEY}+."),
            Box::new(|v| v.interrupt_target()),
        );
        on(
            &format!("{MOD_KEY}+backspace"),
            Box::new(|v| {
                if let Some(a) = v.target() {
                    v.confirm_remove(&a);
                }
            }),
        );
        for k in ["j", "down"] {
            on(k, Box::new(|v| v.move_sel(1)));
        }
        for k in ["k", "up"] {
            on(k, Box::new(|v| v.move_sel(-1)));
        }
        for k in ["enter", "o"] {
            let me_ent = self.weak();
            let _ = s.on_key(k, move || {
                let Some(v_rc) = me_ent.upgrade() else { return };
                let ask_send = {
                    let mut v = v_rc.borrow_mut();
                    if v.tour.is_some() {
                        return;
                    }
                    if let Some(f) = v.ask_send.clone() {
                        Some(f)
                    } else {
                        if let Some(c) = v.hooks.focus.as_ref().and_then(|h| h.focus_composer(&v)) {
                            c.focus();
                        } else if let Some(sel) = v.sel.clone() {
                            v.open_focus_agent(&sel);
                        }
                        None
                    }
                };
                if let Some(f) = ask_send {
                    f();
                }
            });
        }
        on("a", Box::new(|v| v.answer(true, false)));
        on("shift+a", Box::new(|v| v.answer(true, true)));
        on("d", Box::new(|v| v.answer(false, false)));
        on(&format!("{MOD_KEY}+y"), Box::new(|v| v.answer(true, false)));
        on(
            &format!("{MOD_KEY}+shift+y"),
            Box::new(|v| v.answer(true, true)),
        );
        on(
            &format!("{MOD_KEY}+shift+d"),
            Box::new(|v| v.answer(false, false)),
        );
        on(".", Box::new(|v| v.interrupt_target()));
        on(
            "r",
            Box::new(|v| {
                if let Some(a) = v.target() {
                    v.open_rename(&a);
                }
            }),
        );
        on("c", Box::new(View::toggle_changes));
        on(
            &format!("{MOD_KEY}+shift+c"),
            Box::new(View::toggle_changes),
        );
        on("/", Box::new(View::open_palette));
        for k in ["shift+/", "?", "shift+?"] {
            on(k, Box::new(View::open_shortcuts));
        }
        let me_esc = self.weak();
        let _ = s.on_key("escape", move || {
            let Some(v_rc) = me_esc.upgrade() else { return };
            let mut v = v_rc.borrow_mut();
            if v.tour.is_some() {
                return;
            }
            if v.dialog.is_some() {
                v.close_dialog();
                return;
            }
            if let Some(fv) = v.focus.get::<crate::focus::FocusView>() {
                if let Some(chg) = fv.borrow().chg.clone() {
                    if chg.borrow().is_open() {
                        chg.borrow_mut().close();
                        return;
                    }
                }
            }
            if v.focus.is_some() {
                if let Some(h) = v.hooks.focus.clone() {
                    h.close_focus(&mut v);
                }
            } else if v.done_open() {
                v.close_done_goals();
            } else if v.archived_open() {
                v.close_archived();
            } else if !v.goal.is_empty() {
                let g = v.goal.clone();
                v.filter_goal(&g);
            } else if !v.project.is_empty() {
                let p = v.project.clone();
                v.filter_project(&p);
            } else if !v.op_only.is_empty() {
                let o = v.op_only.clone();
                v.filter_operator(&o);
            } else if let Some(sel) = v.sel.take() {
                if let Some(t) = v.tiles.get::<Tile>(&sel.uid) {
                    t.borrow_mut().set_selected(&v.set, false);
                }
            }
        });
    }

    /// Port of Go `(v *View) confirmEnd(a *Agent)`.
    pub fn confirm_end(&mut self, a: &Arc<Agent>) {
        if Arc::ptr_eq(a, &self.hub.dispatcher) {
            return;
        }
        let title = a.snapshot().meta.title;
        let reflecting = a.mu.lock().refl.is_some();
        let text = if reflecting {
            "It is writing what it learned to memory. Ending it now skips that and stops its process."
        } else {
            "This stops its process. Its conversation stays, and the next message picks it up again."
        };
        let a_stop = a.clone();
        let ok_cb = self.cb(move |v| {
            v.close_dialog();
            agent_stop(&a_stop);
        });
        let close_cb = self.cb(View::close_dialog);
        self.show_dialog(dialog(format!("End {title}?")).card_size(440.0, 170.0).kids([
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
                    button("Cancel").on_click(close_cb),
                    button("End session").primary().on_click(ok_cb),
                ]),
        ]));
    }

    /// Port of Go `(v *View) confirmResume(list []*Agent)`.
    pub fn confirm_resume(&mut self, list: &[Arc<Agent>]) {
        let head = if list.len() > 1 {
            format!(
                "Switchboard quit while these {} sessions were in the middle of a turn or had background work running:",
                list.len()
            )
        } else {
            "Switchboard quit while this session was in the middle of a turn or had background work running:".to_string()
        };
        let hub = self.hub.clone();
        let list_c = list.to_vec();
        self.resume_dialog(
            list,
            &head,
            "Resume tells each one Switchboard restarted and to carry on where it left off.",
            move || {
                let h = hub.clone();
                let l = list_c.clone();
                std::thread::spawn(move || h.resume(&l));
            },
        );
    }

    /// Port of Go `(v *View) confirmReconnect(on string, list []*Agent)`.
    pub fn confirm_reconnect(&mut self, on: &str, list: &[Arc<Agent>]) {
        let head = if list.len() > 1 {
            format!(
                "The connection to {on} dropped while these {} sessions were working:",
                list.len()
            )
        } else {
            format!("The connection to {on} dropped while this session was working:")
        };
        let hub = self.hub.clone();
        let list_c = list.to_vec();
        self.resume_dialog(
            list,
            &head,
            "Resume tells each one its turn stopped and to carry on where it left off.",
            move || {
                let h = hub.clone();
                let l = list_c.clone();
                std::thread::spawn(move || h.resume(&l));
            },
        );
    }

    /// Port of Go `(v *View) resumeDialog(...)`.
    pub fn resume_dialog(
        &mut self,
        list: &[Arc<Agent>],
        head: &str,
        what: &str,
        resume: impl Fn() + 'static,
    ) {
        let mut names: Vec<String> = list
            .iter()
            .map(|a| format!("• {}", a.snapshot().meta.title))
            .collect();
        if names.len() > 8 {
            let extra = list.len() - 7;
            names.truncate(7);
            names.push(format!("• and {extra} more"));
        }
        let ok_cb = self.cb(move |v| {
            v.close_dialog();
            resume();
        });
        let close_cb = self.cb(View::close_dialog);
        self.show_dialog(
            dialog("Resume interrupted sessions?")
                .card_size(460.0, 170.0 + 18.0 * names.len() as f64)
                .kids([
                    vstack()
                        .gap(8.0)
                        .align(Align::Stretch)
                        .anchor(A {
                            left: px(20.0),
                            right: px(20.0),
                            top: px(16.0),
                            ..A::default()
                        })
                        .kids([
                            label(head).font_size(13.0).color("$inkDim").wrap(),
                            label(names.join("\n")).font_size(13.0).wrap(),
                            label(what).font_size(13.0).color("$inkDim").wrap(),
                        ]),
                    hstack()
                        .gap(8.0)
                        .anchor(A {
                            right: px(20.0),
                            bottom: px(20.0),
                            ..A::default()
                        })
                        .kids([
                            button("Not now").on_click(close_cb),
                            button("Resume all").primary().on_click(ok_cb),
                        ]),
                ]),
        );
    }

    /// Port of Go `(v *View) sessionItem(a, s) paletteItem`.
    pub fn session_item(&self, a: &Arc<Agent>, s: &Snapshot) -> PaletteItem {
        let a_c = a.clone();
        PaletteItem {
            label: format!(
                "{}  ·  {}  ·  {}",
                s.meta.title,
                provider_name(&s.meta.provider),
                s.state
            ),
            hint: String::new(),
            glyph: state_icon(s.state).to_string(),
            run: Rc::new(self.cb(move |v| {
                v.select_agent(&a_c);
                v.open_focus_agent(&a_c);
            })),
            group: "Sessions".to_string(),
        }
    }

    /// Port of Go `(v *View) paletteItems() []paletteItem`.
    pub fn palette_items(&self) -> Vec<PaletteItem> {
        let item = |lbl: String, hint: String, glyph: &str, run: Rc<dyn Fn()>, group: &str| {
            PaletteItem {
                label: lbl,
                hint,
                glyph: glyph.to_string(),
                run,
                group: group.to_string(),
            }
        };
        let mut items = vec![
            item(
                "New session".into(),
                format!("{MOD_LABEL}N"),
                IC_PLUS,
                Rc::new(self.cb(View::open_new)),
                "Actions",
            ),
            item(
                "Ask the dispatcher".into(),
                String::new(),
                IC_SPARKLES,
                Rc::new(self.cb(|v| {
                    if let Some(cmd) = &v.cmd {
                        cmd.focus();
                    }
                })),
                "Actions",
            ),
            item(
                "Write a message".into(),
                format!("{MOD_LABEL}L"),
                IC_SEND,
                Rc::new(self.cb(|v| {
                    if let Some(c) = v.hooks.focus.as_ref().and_then(|h| h.focus_composer(v)) {
                        c.focus();
                    } else if let Some(cmd) = &v.cmd {
                        cmd.focus();
                    }
                })),
                "Actions",
            ),
            item(
                "Next session that needs you".into(),
                format!("{MOD_LABEL}J"),
                IC_HAND,
                Rc::new(self.cb(View::next_waiting)),
                "Actions",
            ),
            item(
                "All sessions".into(),
                format!("{MOD_LABEL}0"),
                IC_LAYERS,
                Rc::new(self.cb(|v| {
                    if let Some(h) = v.hooks.focus.clone() {
                        h.close_focus(v);
                    }
                })),
                "Actions",
            ),
            item(
                "Show done goals".into(),
                String::new(),
                IC_CHECK,
                Rc::new(self.cb(View::open_done_goals)),
                "Actions",
            ),
            item(
                "Archived sessions".into(),
                String::new(),
                IC_ARCHIVE,
                Rc::new(self.cb(View::open_archived)),
                "Actions",
            ),
            item(
                "Keyboard shortcuts".into(),
                "?".into(),
                IC_KEYS,
                Rc::new(self.cb(View::open_shortcuts)),
                "Actions",
            ),
            item(
                "Show the tour".into(),
                String::new(),
                IC_SPARKLES,
                Rc::new(self.cb(View::start_tour)),
                "Actions",
            ),
            item(
                "Settings".into(),
                format!("{MOD_LABEL},"),
                IC_SETTINGS,
                Rc::new(self.cb(|v| {
                    if let Some(h) = v.hooks.settings.clone() {
                        h.open_settings(v);
                    }
                })),
                "Actions",
            ),
            item(
                "Check for updates".into(),
                String::new(),
                IC_RETRY,
                Rc::new(self.cb(View::check_for_updates)),
                "Actions",
            ),
            item(
                "Report a problem".into(),
                String::new(),
                IC_ALERT,
                Rc::new(self.cb(|v| {
                    if let Some(h) = v.hooks.settings.clone() {
                        h.report_problem(v);
                    }
                })),
                "Actions",
            ),
        ];

        let upd_tag = self.hub.mu.lock().update_tag.clone();
        if !upd_tag.is_empty() {
            items.push(item(
                format!(
                    "Restart to update to {}",
                    upd_tag.trim_start_matches('v')
                ),
                String::new(),
                IC_SETTINGS,
                Rc::new(self.cb(View::restart_to_update)),
                "Actions",
            ));
        }

        if let Some(a) = self.target() {
            let is_arch = self.hub.archived().iter().any(|x| Arc::ptr_eq(x, &a));
            let title = a.snapshot().meta.title;
            let g = format!("On {title}");
            if is_arch {
                let a_res = a.clone();
                let hub_res = self.hub.clone();
                let a_rem = a.clone();
                items.push(item(
                    "Restore to the wall".into(),
                    String::new(),
                    IC_ARCHIVE,
                    Rc::new(move || {
                        let h = hub_res.clone();
                        let a = a_res.clone();
                        std::thread::spawn(move || {
                            crate::changes_view::archive::hub_restore(&h, &a);
                        });
                    }),
                    &g,
                ));
                items.push(item(
                    "Remove".into(),
                    String::new(),
                    IC_CIRCLE,
                    Rc::new(self.cb(move |v| v.confirm_remove(&a_rem))),
                    &g,
                ));
            } else {
                let a_int = a.clone();
                items.push(item(
                    "Allow what it asks".into(),
                    format!("A  {MOD_LABEL}Y"),
                    IC_CHECK,
                    Rc::new(self.cb(|v| v.answer(true, false))),
                    &g,
                ));
                items.push(item(
                    "Deny what it asks".into(),
                    format!("D  {SHIFT_LABEL}{MOD_LABEL}D"),
                    IC_FAIL,
                    Rc::new(self.cb(|v| v.answer(false, false))),
                    &g,
                ));
                items.push(item(
                    "Interrupt the turn".into(),
                    format!("{MOD_LABEL}."),
                    IC_PAUSE,
                    Rc::new(move || agent_interrupt(&a_int)),
                    &g,
                ));
                let a_ren = a.clone();
                items.push(item(
                    "Rename".into(),
                    "R".into(),
                    IC_CIRCLE,
                    Rc::new(self.cb(move |v| v.open_rename(&a_ren))),
                    &g,
                ));
                if !Arc::ptr_eq(&a, &self.hub.dispatcher) {
                    let a_end = a.clone();
                    let a_arch = a.clone();
                    let a_rem = a.clone();
                    items.push(item(
                        "End the session".into(),
                        String::new(),
                        IC_CIRCLE,
                        Rc::new(self.cb(move |v| v.confirm_end(&a_end))),
                        &g,
                    ));
                    items.push(item(
                        "Archive the session".into(),
                        String::new(),
                        IC_ARCHIVE,
                        Rc::new(self.cb(move |v| v.archive_session(&a_arch))),
                        &g,
                    ));
                    items.push(item(
                        "Remove from the wall".into(),
                        format!("{MOD_LABEL}{BACKSPACE_LABEL}"),
                        IC_CIRCLE,
                        Rc::new(self.cb(move |v| v.confirm_remove(&a_rem))),
                        &g,
                    ));
                }
                for hi in self.host_items(&a, &g) {
                    let run = hi.run;
                    items.push(PaletteItem {
                        label: hi.label,
                        hint: hi.key,
                        glyph: hi.glyph.to_string(),
                        run: Rc::new(self.cb(move |v| run(v))),
                        group: hi.group,
                    });
                }
            }
        }

        for hi in self.host_actions() {
            let run = hi.run;
            items.push(PaletteItem {
                label: hi.label,
                hint: hi.key,
                glyph: hi.glyph.to_string(),
                run: Rc::new(self.cb(move |v| run(v))),
                group: hi.group,
            });
        }
        for si in self.script_palette_items() {
            let run = si.run;
            items.push(PaletteItem {
                label: si.label,
                hint: si.key,
                glyph: si.glyph.to_string(),
                run: Rc::new(self.cb(move |v| run(v))),
                group: si.group,
            });
        }

        items.extend(self.operator_palette_items());
        for a in &self.shown {
            items.push(self.session_item(a, &a.snapshot()));
        }

        let (open, done) = self.goal_rows();
        for g in &open {
            let name = g.name.clone();
            items.push(item(
                format!("Mark {name} done"),
                String::new(),
                IC_CHECK,
                Rc::new(self.cb(move |v| v.mark_goal_done(&name))),
                "Goals",
            ));
        }
        for g in &done {
            let name = g.name.clone();
            let hub = self.hub.clone();
            items.push(item(
                format!("Reopen {name}"),
                String::new(),
                IC_TARGET,
                Rc::new(move || {
                    let h = hub.clone();
                    let n = name.clone();
                    std::thread::spawn(move || hub_set_goal_done(&h, &n, false));
                }),
                "Goals",
            ));
        }
        for g in open.iter().chain(done.iter()) {
            let name = g.name.clone();
            items.push(item(
                format!("Remove {name}"),
                String::new(),
                IC_CIRCLE,
                Rc::new(self.cb(move |v| v.confirm_remove_goal(&name))),
                "Goals",
            ));
        }

        if !self.project.is_empty() {
            let p = self.project.clone();
            items.push(item(
                "All projects".into(),
                String::new(),
                IC_FOLDER,
                Rc::new(self.cb(move |v| v.filter_project(&p))),
                "Projects",
            ));
        }
        if !self.host_only.is_empty() {
            items.push(item(
                "All hosts".into(),
                String::new(),
                IC_FOLDER,
                Rc::new(self.cb(|v| v.filter_host(""))),
                "Hosts",
            ));
        }
        let hosts = self.wall_hosts();
        if hosts.len() > 1 {
            for name in hosts {
                let n = name.clone();
                items.push(item(
                    format!("Show only sessions on {name}"),
                    String::new(),
                    IC_FOLDER,
                    Rc::new(self.cb(move |v| v.filter_host(&n))),
                    "Hosts",
                ));
            }
        }
        let projs = self.projects();
        if projs.len() > 1 {
            for name in projs {
                let n = name.clone();
                items.push(item(
                    format!("Show only {name}"),
                    String::new(),
                    IC_FOLDER,
                    Rc::new(self.cb(move |v| v.filter_project(&n))),
                    "Projects",
                ));
            }
        }

        for name in theme_names(self.set.themes.keys()) {
            let hub = self.hub.clone();
            let n = name.clone();
            items.push(item(
                format!("{name} theme"),
                String::new(),
                IC_SETTINGS,
                Rc::new(move || {
                    let h = hub.clone();
                    let theme = n.clone();
                    std::thread::spawn(move || {
                        h.mu.lock().settings.theme = theme;
                        h.save();
                        h.each(|v| v.settings_changed());
                    });
                }),
                "Theme",
            ));
        }

        items
    }

    /// Port of Go `(v *View) openPalette()`.
    pub fn open_palette(&mut self) {
        let all = self.palette_items();
        let mut live = Vec::with_capacity(self.shown.len());
        let mut live_snaps = Vec::with_capacity(self.shown.len());
        for a in &self.shown {
            let s = a.snapshot();
            live.push(self.session_item(a, &s));
            live_snaps.push(s);
        }
        let field = text_field("")
            .placeholder("Type a command or a session, or a message for the dispatcher");
        let list = vstack()
            .gap(2.0)
            .align(Align::Stretch)
            .no_fade()
            .anchor(A {
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                ..A::default()
            });

        struct PalState {
            matches: Vec<PaletteItem>,
            rows: Vec<Node>,
            hi: usize,
        }
        let st = Rc::new(RefCell::new(PalState {
            matches: Vec::new(),
            rows: Vec::new(),
            hi: 0,
        }));

        let me_run = self.weak();
        let run_item = Rc::new(move |it: PaletteItem| {
            if let Some(v) = me_run.upgrade() {
                v.borrow_mut().close_dialog();
            }
            (it.run)();
        });

        let render = {
            let st = st.clone();
            let list = list.clone();
            let run_item = run_item.clone();
            Rc::new(move || {
                let mut s = st.borrow_mut();
                list.clear();
                s.rows.clear();
                let mut group = String::new();
                let hi = s.hi;
                let items = s.matches.clone();
                for (i, it) in items.into_iter().enumerate() {
                    if it.group != group {
                        group = it.group.clone();
                        list.add(panel().h(28.0).kids([label(group.to_uppercase())
                            .font_size(11.0)
                            .weight(650)
                            .color("$inkFaint")
                            .anchor(A {
                                left: px(12.0),
                                bottom: px(4.0),
                                ..A::default()
                            })]));
                    }
                    let bg = if i == hi { "$control" } else { "$panel" };
                    let it_run = it.clone();
                    let run_c = run_item.clone();
                    let row = panel().h(36.0).radius(6.0).bg(bg).no_fade().kids([
                        glass()
                            .hover_fill("$hover")
                            .anchor(fill())
                            .on_pick(move |_, _, _| run_c(it_run.clone())),
                        hstack()
                            .gap(10.0)
                            .align(Align::Center)
                            .anchor(A {
                                left: px(12.0),
                                right: px(12.0),
                                top: px(0.0),
                                bottom: px(0.0),
                                ..A::default()
                            })
                            .kids([
                                icon(&it.glyph, 14.0, "$inkDim"),
                                label(clip(&it.label, 70)).font_size(13.0).fill(1.0),
                            ]),
                    ]);
                    if !it.hint.is_empty() {
                        row.add(kbd(&it.hint).anchor(A {
                            right: px(12.0),
                            center_y: px(0.0),
                            ..A::default()
                        }));
                    }
                    list.add(row.clone());
                    s.rows.push(row);
                }
                if s.matches.is_empty() {
                    list.add(
                        label("Enter sends this to the dispatcher")
                            .font_size(13.0)
                            .color("$inkFaint")
                            .pad(10.0),
                    );
                }
            })
        };

        let filter = {
            let st = st.clone();
            let render = render.clone();
            Rc::new(move |q: &str| {
                let words = search_words(q);
                let ql = q.trim().to_lowercase();
                let mut matches = Vec::new();
                let mut shown = std::collections::HashSet::new();
                let mut end: Option<usize> = None;
                for it in &all {
                    if ql.is_empty() || fuzzy(&it.label.to_lowercase(), &ql) {
                        matches.push(it.clone());
                        if it.group == "Sessions" {
                            shown.insert(it.label.clone());
                            end = Some(matches.len());
                        }
                    }
                }
                let mut found = Vec::new();
                for (i, snap) in live_snaps.iter().enumerate() {
                    if !words.is_empty()
                        && search_session(snap, &words)
                        && !shown.contains(&live[i].label)
                    {
                        found.push(live[i].clone());
                    }
                }
                let pos = end.unwrap_or(matches.len());
                matches.splice(pos..pos, found);
                {
                    let mut s = st.borrow_mut();
                    s.matches = matches;
                    s.hi = 0;
                }
                render();
            })
        };

        {
            let filter_c = filter.clone();
            field.on_input(move |q| filter_c(q));
        }
        {
            let st = st.clone();
            field.on_nav(move |d| {
                let mut s = st.borrow_mut();
                let n = s.matches.len();
                if n > 0 {
                    s.rows[s.hi].bg("$panel");
                    s.hi = ((s.hi as isize + d as isize).rem_euclid(n as isize)) as usize;
                    s.rows[s.hi].bg("$control").reveal();
                }
            });
        }
        {
            let st = st.clone();
            let run_item = run_item.clone();
            let me = self.weak();
            field.on_submit(move |q| {
                let chosen = {
                    let s = st.borrow();
                    s.matches.get(s.hi).cloned()
                };
                if let Some(it) = chosen {
                    run_item(it);
                    return;
                }
                if !q.trim().is_empty() {
                    if let Some(v_rc) = me.upgrade() {
                        let (msg, disp) = {
                            let mut v = v_rc.borrow_mut();
                            let msg = v.route_operator(q);
                            v.close_dialog();
                            (msg, v.hub.dispatcher.clone())
                        };
                        std::thread::spawn(move || disp.send_from(&msg, ""));
                    }
                }
            });
        }

        filter("");
        let d = dialog("").card_size(620.0, 460.0).kids([
            hstack()
                .gap(10.0)
                .align(Align::Center)
                .anchor(A {
                    left: px(16.0),
                    right: px(16.0),
                    top: px(14.0),
                    ..A::default()
                })
                .kids([icon(IC_SEARCH, 16.0, "$inkFaint"), field.fill(1.0)]),
            panel().h(1.0).bg("$edgeSoft").anchor(A {
                left: px(0.0),
                right: px(0.0),
                top: px(60.0),
                ..A::default()
            }),
            scroll()
                .anchor(A {
                    left: px(8.0),
                    right: px(8.0),
                    top: px(68.0),
                    bottom: px(8.0),
                    ..A::default()
                })
                .kids([list]),
        ]);
        self.show_dialog(d);
        field.focus();
    }

    /// Port of Go `(v *View) gatherRemoveFacts(a, m)`.
    pub fn gather_remove_facts(&self, a: &Arc<Agent>, m: &Meta) -> RemoveFacts {
        let mut f = RemoveFacts::default();
        if !m.worktree.is_empty() {
            for other in self.hub.agents() {
                if !Arc::ptr_eq(&other, a) && other.snapshot().meta.worktree == m.worktree {
                    f.heir = other.snapshot().meta.title;
                    return f;
                }
            }
            f.top = m.worktree.clone();
        }
        f
    }

    /// Port of Go `(v *View) confirmRemove(a *Agent)`.
    pub fn confirm_remove(&mut self, a: &Arc<Agent>) {
        if Arc::ptr_eq(a, &self.hub.dispatcher) {
            return;
        }
        let m = a.snapshot().meta;
        if m.host.is_empty() {
            let f = self.gather_remove_facts(a, &m);
            self.show_remove(a, &m, f);
            return;
        }
        let close_cb = self.cb(View::close_dialog);
        let d = dialog(format!("Remove {}?", m.title))
            .card_size(480.0, 150.0)
            .kids([
                label(format!("Checking its work on {}…", m.host))
                    .font_size(13.0)
                    .color("$inkDim")
                    .anchor(A {
                        left: px(20.0),
                        top: px(16.0),
                        ..A::default()
                    }),
                button("Cancel")
                    .anchor(A {
                        right: px(20.0),
                        bottom: px(20.0),
                        ..A::default()
                    })
                    .on_click(close_cb),
            ]);
        self.show_dialog(d.clone());
        if let Some(pv) = self.pinned() {
            let a_bg = a.clone();
            let m_bg = m.clone();
            std::thread::spawn(move || {
                let f = RemoveFacts {
                    top: m_bg.worktree.clone(),
                    ..Default::default()
                };
                pv.update(move |v| {
                    let mut v = v.borrow_mut();
                    if v.dialog.is_some() {
                        v.show_remove(&a_bg, &m_bg, f);
                    }
                });
            });
        }
    }

    /// Port of Go `(v *View) showRemove(a, m, f)`.
    pub fn show_remove(&mut self, a: &Arc<Agent>, m: &Meta, f: RemoveFacts) {
        let mut text = if !m.operator.is_empty() && a.mu.lock().refl.is_some() {
            "It first takes up to 2 minutes to write what it learned to memory, then ends and leaves the wall. Its conversation stays on disk.".to_string()
        } else {
            "This ends its process and takes it off the wall. Its conversation stays on disk."
                .to_string()
        };
        let a_rem = a.clone();
        let rem_cb = self.cb(move |v| {
            v.close_dialog();
            let hub = v.hub.clone();
            let a = a_rem.clone();
            std::thread::spawn(move || hub_remove_agent(&hub, &a));
        });
        let close_cb = self.cb(View::close_dialog);
        let mut buttons = vec![
            button("Cancel").on_click(close_cb),
            button("Remove").primary().on_click(rem_cb),
        ];
        if !m.worktree.is_empty() {
            if !f.heir.is_empty() {
                text.push_str(&format!(
                    " Its worktree stays for {}, which works in it.",
                    f.heir
                ));
            } else if f.left_err.is_none() && f.left.is_empty() {
                text.push_str(&format!(
                    " Its worktree and branch {} go too, since all their work is merged or pushed.",
                    m.work_branch
                ));
            } else {
                let left = if f.left.is_empty() {
                    "changes Switchboard could not check".to_string()
                } else {
                    f.left
                };
                text = format!(
                    "Its worktree has {left}. Keep worktree leaves it at {} on branch {}. Delete worktree throws that work away.",
                    short_path_on(&m.host, &f.top),
                    m.work_branch
                );
                let a1 = a.clone();
                let a2 = a.clone();
                buttons = vec![
                    button("Cancel").on_click(self.cb(View::close_dialog)),
                    button("Delete worktree").on_click(self.cb(move |v| {
                        v.close_dialog();
                        let h = v.hub.clone();
                        let a = a1.clone();
                        std::thread::spawn(move || hub_remove_agent(&h, &a));
                    })),
                    button("Keep worktree")
                        .primary()
                        .on_click(self.cb(move |v| {
                            v.close_dialog();
                            let h = v.hub.clone();
                            let a = a2.clone();
                            std::thread::spawn(move || hub_remove_agent(&h, &a));
                        })),
                ];
            }
        }
        if !f.unfetched.is_empty() {
            text.push_str(&format!(" Its {}.", f.unfetched));
        }
        if !m.host.is_empty() && self.hub.hosts().host_state(&m.host) != HostState::Connected {
            text.push_str(&format!(
                " {} is unreachable, so its checkpoints, and its worktree if you remove it, are cleaned up when the host is back.",
                m.host
            ));
        }
        self.show_dialog(
            dialog(format!("Remove {}?", m.title))
                .card_size(480.0, 210.0)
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
                        .kids(buttons),
                ]),
        );
    }

    /// Port of Go `(v *View) fillEmptyAgents()`.
    pub fn fill_empty_agents(&mut self) {
        let Some(agents_node) = self.empty_agents.clone() else {
            return;
        };
        agents_node.clear();
        self.empty_cards.clear();
        let on = self.set.dispatcher_host.clone();
        let bins: HashMap<String, String> = self
            .hub
            .bins
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let installed = agents_here(&bins);
        let known = on.is_empty() || self.hub.hosts().host_state(&on) == HostState::Connected;
        let os = goos();

        for &p in &PROVIDERS {
            let mut title = provider_name(p).to_string();
            if !on.is_empty() {
                title.push_str(" on ");
                title.push_str(&on);
            }
            let head = hstack().gap(10.0).align(Align::Center).kids([
                icon(agent_icon(p), 14.0, "$inkDim"),
                label(&title).font_size(13.0).weight(560).fill(1.0),
            ]);
            let body = vstack()
                .gap(8.0)
                .pad(10.0)
                .align(Align::Stretch)
                .anchor(A {
                    left: px(0.0),
                    right: px(0.0),
                    ..A::default()
                })
                .kids([head.clone()]);
            let card = panel()
                .h(36.0)
                .bg("$panel")
                .radius(8.0)
                .border("$edgeSoft", 1.0)
                .kids([body.clone()]);
            if !known {
                head.add(
                    label(format!("Unknown until {on} connects"))
                        .font_size(12.0)
                        .color("$inkFaint"),
                );
            } else if installed.iter().any(|x| x == p) {
                head.add(icon(IC_CHECK, 13.0, "$stReady"));
                head.add(label("Installed").font_size(12.0).color("$stReady"));
            } else {
                let cmd = install_command(p, os).to_string();
                let name = provider_name(p).to_string();
                head.add(icon(IC_CIRCLE, 13.0, "$inkFaint"));
                head.add(label("Not installed").font_size(12.0).color("$inkFaint"));
                let cmd_copy = cmd.clone();
                let copy_cb = self.cb(move |v| {
                    if let Some(s) = &v.s {
                        s.write_clipboard(&cmd_copy);
                    }
                    v.toast(&format!("Copied the {name} install command."));
                });
                body.add(hstack().gap(10.0).align(Align::Center).kids([
                    label(&cmd)
                        .font_size(12.0)
                        .mono()
                        .color("$ink")
                        .wrap()
                        .selectable()
                        .fill(1.0),
                    icon_button(IC_COPY, "Copy the install command", copy_cb),
                ]));
                card.h(84.0);
            }
            self.empty_cards.push([card.clone(), body]);
            agents_node.add(card);
        }
        self.fit_empty();
    }

    /// Port of Go `(v *View) buildEmpty() *caution.Node`.
    pub fn build_empty(&mut self) -> Node {
        let agents = vstack().gap(6.0).align(Align::Stretch).w(EMPTY_W);
        self.empty_agents = Some(agents.clone());
        self.fill_empty_agents();
        let examples = vstack().gap(6.0).align(Align::Stretch).w(EMPTY_W);
        for ex in [
            "Start a Claude session in ~/code/app to fix the failing tests",
            "Split the settings page redesign across three Codex sessions",
            "Ask Gemini to write docs for the new billing API",
        ] {
            let ex_s = ex.to_string();
            let pick_cb = self.cb(move |v| {
                if let Some(cmd) = &v.cmd {
                    cmd.set_value_now(&ex_s);
                    v.keep_bar_draft_wall();
                    cmd.focus();
                }
            });
            examples.add(
                panel()
                    .h(40.0)
                    .bg("$panel")
                    .radius(8.0)
                    .border("$edgeSoft", 1.0)
                    .kids([
                        glass()
                            .hover_fill("$hover")
                            .anchor(fill())
                            .on_pick(move |_, _, _| pick_cb()),
                        hstack()
                            .gap(10.0)
                            .align(Align::Center)
                            .anchor(A {
                                left: px(14.0),
                                right: px(14.0),
                                center_y: px(0.0),
                                ..A::default()
                            })
                            .kids([
                                icon(IC_SPARKLES, 14.0, "$accent"),
                                label(ex)
                                    .font_size(13.0)
                                    .color("$inkDim")
                                    .wrap()
                                    .fill(1.0),
                            ]),
                    ]),
            );
        }
        let empty_arch = hstack().gap(8.0).align(Align::Center);
        self.empty_arch = Some(empty_arch.clone());
        self.empty_arch_label = "\0".into();

        let lead = label(EMPTY_LEAD).font_size(13.0).color("$inkDim").wrap();
        self.empty_wide = vec![agents.clone(), examples.clone(), lead.clone()];
        let empty_icon = icon(IC_LAYERS, 40.0, "$inkFaint");
        self.empty_icon = Some(empty_icon.clone());
        self.empty_icon_on = true;
        let empty_top = panel().h(0.0);
        self.empty_top = Some(empty_top.clone());

        let new_cb = self.cb(View::open_new);
        let shortcuts_cb = self.cb(View::open_shortcuts);
        let empty_body = vstack().gap(16.0).align(Align::Center).kids([
            empty_icon,
            vstack().gap(6.0).align(Align::Center).kids([
                label("No sessions yet").font_size(20.0).weight(650),
                lead,
            ]),
            hstack().gap(8.0).align(Align::Center).kids([
                button("New session").primary().on_click(new_cb),
                kbd(&format!("{MOD_LABEL}N")),
                shortcuts_hint(shortcuts_cb),
            ]),
            empty_arch,
            label("AGENTS")
                .font_size(11.0)
                .weight(650)
                .color("$inkFaint"),
            agents,
            label("TRY THE DISPATCHER")
                .font_size(11.0)
                .weight(650)
                .color("$inkFaint"),
            examples,
        ]);
        self.empty_body = Some(empty_body.clone());

        let sc = scroll().anchor(fill()).kids([vstack()
            .pad(EMPTY_PAD)
            .align(Align::Center)
            .anchor(A {
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                ..A::default()
            })
            .kids([empty_top, empty_body])]);
        self.empty_go = Some(sc.clone());
        sc
    }

    /// Port of Go `(v *View) fitEmpty()`.
    pub fn fit_empty(&mut self) {
        self.fit_empty_try(20);
    }

    fn fit_empty_try(&mut self, tries: u32) {
        let (Some(_), Some(empty_go)) = (&self.empty_body, &self.empty_go) else {
            return;
        };
        if empty_go.parent().is_none() {
            return;
        }
        let me = self.weak();
        empty_go.bounds(move |_, _, w, h| {
            let Some(v_rc) = me.upgrade() else { return };
            let mut v = v_rc.borrow_mut();
            if w <= 0.0 || h <= 0.0 {
                if tries > 0 {
                    if let Some(later) = v.later() {
                        let me2 = v.weak();
                        later(
                            Duration::from_millis(50),
                            Box::new(move || {
                                if let Some(v_rc) = me2.upgrade() {
                                    v_rc.borrow_mut().fit_empty_try(tries - 1);
                                }
                            }),
                        );
                    }
                }
                return;
            }
            let col = (w - 2.0 * EMPTY_PAD).min(EMPTY_W).max(0.0);
            if v.empty_wide.len() >= 3 {
                v.empty_wide[0].w(col);
                v.empty_wide[1].w(col);
                let lead_w = drawn_w(EMPTY_LEAD, 13.0, FontOpts::default()).ceil() + 2.0;
                v.empty_wide[2].w(lead_w.min(w - 2.0 * EMPTY_PAD).max(0.0));
            }
            let cards = v.empty_cards.clone();
            let left = Rc::new(RefCell::new(cards.len()));
            if cards.is_empty() {
                v.center_empty(h);
                return;
            }
            for [card, body] in cards {
                let left = left.clone();
                let me_c = v.weak();
                body.bounds(move |_, _, _, ch| {
                    card.h(ch);
                    let rem = {
                        let mut l = left.borrow_mut();
                        *l = l.saturating_sub(1);
                        *l
                    };
                    if rem == 0 {
                        if let Some(v_rc) = me_c.upgrade() {
                            v_rc.borrow_mut().center_empty(h);
                        }
                    }
                });
            }
        });
    }

    fn center_empty(&mut self, h: f64) {
        let Some(empty_body) = self.empty_body.clone() else {
            return;
        };
        let me = self.weak();
        empty_body.bounds(move |_, _, _, mut bh| {
            let Some(v_rc) = me.upgrade() else { return };
            let mut v = v_rc.borrow_mut();
            if !v.empty_icon_on {
                bh += EMPTY_ICON_H;
            }
            let on = bh + 2.0 * EMPTY_PAD <= h;
            if on != v.empty_icon_on {
                v.empty_icon_on = on;
                if let (Some(eb), Some(ei)) = (&v.empty_body, &v.empty_icon) {
                    if on {
                        eb.insert(0, ei.clone());
                    } else {
                        ei.remove();
                    }
                }
            }
            if !on {
                bh -= EMPTY_ICON_H;
            }
            if let Some(et) = &v.empty_top {
                et.h(((h - bh) / 2.0 - EMPTY_PAD - 20.0).max(0.0));
            }
        });
    }

    /// Port of Go `(v *View) openShortcuts()`.
    pub fn open_shortcuts(&mut self) {
        let rows = grid([
            GridCol::fixed(120.0),
            GridCol::fill(1.0).align(Align::Stretch),
        ])
        .col_gap(14.0)
        .row_gap(10.0)
        .anchor(A {
            left: px(24.0),
            right: px(24.0),
            top: px(18.0),
            ..A::default()
        });
        let entries: Vec<(String, &str)> = vec![
            (format!("{MOD_LABEL}K"), "Commands: every action and session"),
            (format!("{MOD_LABEL}F"), "Find text in the open session"),
            (
                format!("{MOD_LABEL}G  {SHIFT_LABEL}{MOD_LABEL}G"),
                "Next or previous match",
            ),
            (format!("{MOD_LABEL}N"), "New session"),
            (
                format!("{MOD_LABEL}L"),
                "Write in the open session, or ask the dispatcher",
            ),
            (format!("{MOD_LABEL}D"), "Switch to the dispatcher"),
            ("J  K".into(), "Move between sessions"),
            (
                "Enter".into(),
                "Open the selected session, write in the open one, or send the answers to a question",
            ),
            (format!("{MOD_LABEL}1 … {MOD_LABEL}9"), "A tab in Settings"),
            (
                format!("A  {MOD_LABEL}Y"),
                "Allow what the selected or first waiting session asks",
            ),
            (
                format!("{SHIFT_LABEL}A  {SHIFT_LABEL}{MOD_LABEL}Y"),
                "Always allow it for that session",
            ),
            (format!("D  {SHIFT_LABEL}{MOD_LABEL}D"), "Deny it"),
            (
                format!("{MOD_LABEL}J"),
                "Jump to the next session that needs you",
            ),
            (".".into(), "Interrupt the turn"),
            (format!("{MOD_LABEL}E"), "Edit the newest pending message"),
            (
                format!("{SHIFT_LABEL}{MOD_LABEL}E"),
                "Interrupt and send pending messages now",
            ),
            (
                format!("C  {SHIFT_LABEL}{MOD_LABEL}C"),
                "Show what the session changed in its folder",
            ),
            ("↑  ↓  J  K".into(), "In Changes, move between files"),
            (
                format!("N  {SHIFT_LABEL}N"),
                "In Changes, go to the next note, or the previous one",
            ),
            ("R".into(), "Rename"),
            (format!("{MOD_LABEL}{BACKSPACE_LABEL}"), "Remove"),
            (
                "Esc".into(),
                "Leave the message box, then back to all sessions",
            ),
            (format!("{MOD_LABEL},"), "Settings"),
        ];
        for (k, desc) in entries {
            rows.add(hstack().kids([kbd(&k)]));
            rows.add(label(desc).font_size(13.0).color("$inkDim"));
        }
        self.show_dialog(
            dialog("Keyboard shortcuts")
                .card_size(520.0, 710.0)
                .kids([rows]),
        );
    }

    pub fn tile_restyle_all(&mut self, set: &Settings) {
        for t_rc in self.tiles.values::<Tile>() {
            let mut t = t_rc.borrow_mut();
            t.restyle(set);
            t.need_look(self);
        }
    }

    pub fn tile_tick_all(&mut self) {
        for t_rc in self.tiles.values::<Tile>() {
            t_rc.borrow_mut().tick_clock();
        }
    }
}

// ------------------------------------------------------------------ Done goals (done.go)

/// Port of Go `doneGoal` (done.go).
#[derive(Clone)]
pub struct DoneGoal {
    pub name: String,
    pub at: GoTime,
    pub stamped: bool,
    pub sessions: usize,
    pub cost: Spend,
    pub preview: Vec<caution::Span>,
}

impl View {
    /// Port of Go `(v *View) doneGoals() []doneGoal` (done.go).
    pub fn done_goals(&self) -> Vec<DoneGoal> {
        let mut by_name: HashMap<String, usize> = HashMap::new();
        let mut latest: HashMap<String, GoTime> = HashMap::new();
        let mut list: Vec<DoneGoal> = Vec::new();
        for a in &self.order {
            let Some(t) = self.tiles.get::<Tile>(&a.uid) else {
                continue;
            };
            let snap = t.borrow().snap.clone();
            let name = snap.meta.goal.clone();
            if !hub_goal_done(&self.hub, &name) {
                continue;
            }
            let idx = if let Some(&i) = by_name.get(&name) {
                i
            } else {
                let at = self.hub.goal_done_at(&name);
                let i = list.len();
                list.push(DoneGoal {
                    name: name.clone(),
                    at,
                    stamped: !at.is_zero(),
                    sessions: 0,
                    cost: Spend::default(),
                    preview: Vec::new(),
                });
                by_name.insert(name.clone(), i);
                i
            };
            let g = &mut list[idx];
            g.sessions += 1;
            g.cost.add(&snap);
            let at = snapshot_last_active(&snap);
            if g.sessions == 1 || latest.get(&name).is_none_or(|prev| at > *prev) {
                latest.insert(name.clone(), at);
                let reply = crate::tile::last_reply(&snap.entries);
                g.preview = crate::tile::one_line_spans(crate::markdown::markdown_spans(&reply));
            }
        }
        for g in &mut list {
            if !g.stamped {
                if let Some(&at) = latest.get(&g.name) {
                    g.at = at;
                }
            }
        }
        list.sort_by(|a, b| {
            match (a.at.is_zero(), b.at.is_zero()) {
                (true, false) => return std::cmp::Ordering::Greater,
                (false, true) => return std::cmp::Ordering::Less,
                _ => {}
            }
            if a.at != b.at {
                return b.at.cmp(&a.at);
            }
            a.name.cmp(&b.name)
        });
        list
    }

    /// Port of Go `(v *View) openDoneGoals()` (done.go).
    pub fn open_done_goals(&mut self) {
        if self.done_screen.is_none() {
            let list = vstack()
                .gap(8.0)
                .pad(WALL_PAD)
                .align(Align::Stretch)
                .anchor(A {
                    left: px(0.0),
                    right: px(0.0),
                    top: px(0.0),
                    ..A::default()
                });
            let screen = panel().bg("$bg").anchor(fill()).kids([caution::dock_panel()
                .anchor(fill())
                .kids([
                    panel().dock(caution::Dock::Top).h(56.0).kids([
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
                                    .on_click(self.cb(View::close_done_goals)),
                                icon(IC_CHECK, 16.0, "$inkDim"),
                                label("Done goals").font_size(15.0).weight(650),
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
                        scroll().anchor(fill()).kids([list.clone()]),
                    ]),
                ])]);
            self.done_list = Some(list);
            self.done_screen = Some(screen);
        }
        if let Some(h) = self.hooks.focus.clone() {
            h.close_focus(self);
        }
        self.draw_done_goals();
        if let (Some(ds), Some(field)) = (&self.done_screen, &self.field) {
            if ds.parent().is_none() {
                field.add(ds.clone());
            }
        }
    }

    /// Port of Go `(v *View) closeDoneGoals()` (done.go).
    pub fn close_done_goals(&mut self) {
        if let Some(ds) = &self.done_screen {
            ds.remove();
        }
    }

    /// Port of Go `(v *View) doneOpen() bool` (done.go).
    pub fn done_open(&self) -> bool {
        self.done_screen
            .as_ref()
            .is_some_and(|ds| ds.parent().is_some())
    }

    /// Port of Go `(v *View) drawDoneGoals()` (done.go).
    pub fn draw_done_goals(&mut self) {
        let Some(done_list) = self.done_list.clone() else {
            return;
        };
        done_list.clear();
        let goals = self.done_goals();
        if goals.is_empty() {
            done_list.add(vstack().gap(6.0).align(Align::Center).pad(60.0).kids([
                icon(IC_CHECK, 32.0, "$inkFaint"),
                label("No done goals").font_size(17.0).weight(650),
                label("Right-click a goal on the wall and choose Goal done to put it here.")
                    .font_size(13.0)
                    .color("$inkDim"),
            ]));
            return;
        }
        let now = sb_core::time::clock::now();
        for g in goals {
            let name = g.name.clone();
            let mut when = crate::changes_view::archive::ago_label(g.at, now);
            let mut tip = format!("Done {when}");
            if when.is_empty() {
                when = "Unknown".to_string();
                tip = "Switchboard did not record when this goal was done".to_string();
            } else if !g.stamped {
                tip = format!(
                    "Done before Switchboard recorded the time. Its sessions were last active {when}"
                );
            }
            let sessions = if g.sessions == 1 {
                "1 session".to_string()
            } else {
                format!("{} sessions", g.sessions)
            };
            let (preview, color) = if g.preview.is_empty() {
                (crate::tile::plain_spans("No reply yet"), "$inkFaint")
            } else {
                (g.preview, "$inkDim")
            };
            let n_show = name.clone();
            let n_reopen = name.clone();
            let n_remove = name.clone();
            let hub_reopen = self.hub.clone();
            let cost_str = g.cost.format_spend();
            let cost_tip = if g.cost.unknowns {
                "Codex and Gemini do not report cost"
            } else {
                ""
            };
            done_list.add(
                panel()
                    .h(60.0)
                    .bg("$panel")
                    .radius(10.0)
                    .border("$edgeSoft", 1.0)
                    .clips()
                    .kids([
                        glass()
                            .hover_fill("$hover")
                            .anchor(fill())
                            .tip(format!("{name}  ·  Show this goal's sessions on the wall"))
                            .on_pick({
                                let cb = self.cb(move |v| v.show_done_goal(&n_show));
                                move |_, _, _| cb()
                            }),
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
                                icon(IC_CHECK, 15.0, "$inkFaint"),
                                vstack().gap(4.0).fill(1.0).clips().kids([
                                    label(clip(&name, 60)).font_size(14.0).weight(620),
                                    crate::tile::preview_text(preview, self.open_link_cb())
                                        .font_size(12.0)
                                        .color(color),
                                ]),
                                label(when).font_size(12.0).color("$inkDim").tip(tip),
                                label(sessions).font_size(12.0).color("$inkFaint"),
                                label(cost_str)
                                    .font_size(12.0)
                                    .mono()
                                    .color("$inkFaint")
                                    .tip(cost_tip),
                                button("Reopen")
                                    .tip(format!("Put {name} back on the wall"))
                                    .on_click(move || {
                                        let h = hub_reopen.clone();
                                        let n = n_reopen.clone();
                                        std::thread::spawn(move || hub_set_goal_done(&h, &n, false));
                                    }),
                                button("Remove")
                                    .on_click(self.cb(move |v| v.confirm_remove_goal(&n_remove))),
                            ]),
                    ]),
            );
        }
    }

    /// Port of Go `(v *View) showDoneGoal(name string)` (done.go).
    pub fn show_done_goal(&mut self, name: &str) {
        self.close_done_goals();
        self.goal = name.to_string();
        self.done_filter = true;
        self.layout_wall();
    }
}

// ------------------------------------------------------------------ WallHooks wiring

/// Concrete `WallHooks` implementation connecting `wall`, `tile`, `newbar`, `operator_wall`,
/// and `idle` into `View`'s shell lifecycle.
pub struct WallHooksImpl;

/// Installs `WallHooksImpl` onto `View`.
pub fn install_wall(v: &mut View) {
    v.install_wall_hooks(Rc::new(WallHooksImpl));
}

impl WallHooks for WallHooksImpl {
    fn build_wall(&self, v: &mut View) -> Node {
        v.build_wall()
    }

    fn layout_wall(&self, v: &mut View) {
        v.layout_wall();
    }

    fn fill_wall(&self, v: &mut View, notes: &[Node]) {
        v.fill_wall(notes);
    }

    fn build_empty(&self, v: &mut View) -> Node {
        v.build_empty()
    }

    fn fit_empty(&self, v: &mut View) {
        v.fit_empty();
    }

    fn add_tile(&self, v: &mut View, a: &Arc<Agent>) {
        v.add_wall_tile(a);
    }

    fn update_tile(&self, v: &mut View, a: &Arc<Agent>, snap: &Snapshot) {
        v.update_tile(a, snap);
    }

    fn render_tile_node(
        &self,
        v: &mut View,
        a: &Arc<Agent>,
        snap: &Snapshot,
    ) -> Option<(Node, Option<Node>, Option<Node>)> {
        let mut t = Tile::new(v, a.clone());
        t.update(v, snap.clone());
        Some((t.node, t.card, t.row))
    }

    fn tile_snap(&self, v: &View, a: &Arc<Agent>) -> Option<Snapshot> {
        v.tiles.get::<Tile>(&a.uid).map(|t| t.borrow().snap.clone())
    }

    fn tile_state(&self, v: &View, a: &Arc<Agent>) -> Option<State> {
        v.tiles.get::<Tile>(&a.uid).and_then(|t| t.borrow().state)
    }

    fn tile_restyle_all(&self, v: &mut View, set: &Settings) {
        v.tile_restyle_all(set);
    }

    fn tile_tick_all(&self, v: &mut View) {
        v.tile_tick_all();
    }

    fn select_agent(&self, v: &mut View, a: &Arc<Agent>) {
        v.select_agent(a);
    }

    fn move_sel(&self, v: &mut View, dir: i32) {
        v.move_sel(dir);
    }

    fn next_waiting(&self, v: &mut View) {
        v.next_waiting();
    }

    fn filter_goal(&self, v: &mut View, goal: &str) {
        v.filter_goal(goal);
    }

    fn display_agents(&self, v: &View) -> Vec<Arc<Agent>> {
        v.display()
    }

    fn open_new(&self, v: &mut View) {
        v.open_new();
    }

    fn bar_open(&self, v: &View) -> bool {
        v.bar_open()
    }

    fn bar_refit(&self, v: &mut View) {
        v.bar_refit();
    }

    fn sync_idle(&self, v: &mut View) {
        v.sync_idle();
    }

    fn watch_idle(&self, v: &mut View) {
        v.watch_idle();
    }

    fn retint_idle(&self, v: &mut View) {
        v.retint_idle();
    }

    fn sync_projects(&self, v: &mut View) {
        v.sync_projects();
    }

    fn sync_operators(&self, v: &mut View) {
        v.sync_operators();
    }

    fn sync_operator_ui(&self, v: &mut View) {
        v.sync_operator_ui();
    }

    fn filter_row(&self, v: &mut View, rail: bool) -> Option<Node> {
        v.filter_row_wall(rail)
    }

    fn route_operator(&self, v: &View, text: &str) -> String {
        v.route_operator(text)
    }

    fn layout_goals(&self, v: &mut View) {
        v.layout_goals();
    }

    fn build_clean(&self, v: &mut View) {
        v.build_clean();
    }

    fn clean_up(&self, v: &mut View) {
        v.clean_up();
    }

    fn check_cleanup(&self, v: &mut View) {
        v.check_cleanup();
    }

    fn draw_limits(&self, v: &mut View) {
        v.draw_limits();
    }

    fn measure_chip(&self, v: &mut View) {
        v.measure_chip();
    }

    fn draw_chip(&self, v: &mut View) -> Option<Node> {
        Some(v.draw_chip())
    }

    fn confirm_end(&self, v: &mut View, a: &Arc<Agent>) {
        v.confirm_end(a);
    }

    fn confirm_remove(&self, v: &mut View, a: &Arc<Agent>) {
        v.confirm_remove(a);
    }

    fn confirm_goal_done(&self, v: &mut View, goal: &str, ask: bool) {
        v.confirm_goal_done(goal, ask);
    }

    fn open_archived(&self, v: &mut View) {
        v.open_archived();
    }

    fn session_menu(&self, v: &View, a: &Arc<Agent>) -> Vec<ContextItem> {
        v.session_menu(a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_view() -> crate::view::ViewRef {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new(Default::default(), dir.path().join("s.json").to_str().unwrap());
        let vref = View::new(None, hub, false);
        install_wall(&mut vref.borrow_mut());
        vref
    }

    #[test]
    fn wall_builds_all_eight_sections_and_layouts_tiles() {
        let vref = test_view();
        let mut v = vref.borrow_mut();
        v.cols = 3;
        let wall_node = v.build_wall();
        assert_eq!(v.sections.len(), 8);
        assert_eq!(v.sections[0].key, "need");
        assert!(v.sections[0].inbox);
        assert_eq!(v.sections[7].key, "ended");
        assert_eq!(wall_node.children().len(), 3 + 8);

        let a1 = Agent::new(
            Arc::downgrade(&v.hub),
            Meta {
                id: "1".into(),
                title: "Fix auth".into(),
                cwd: "/tmp/app".into(),
                goal: "v1".into(),
                ..Default::default()
            },
        );
        a1.mu.lock().state = State::Working;
        let a2 = Agent::new(
            Arc::downgrade(&v.hub),
            Meta {
                id: "2".into(),
                title: "Write docs".into(),
                cwd: "/tmp/app".into(),
                goal: "v1".into(),
                ..Default::default()
            },
        );
        a2.mu.lock().state = State::Done;

        v.add_tile(&a1);
        v.add_tile(&a2);
        v.layout_wall();

        assert_eq!(v.shown.len(), 2);
        // Working comes before Done in stateOrder.
        assert!(Arc::ptr_eq(&v.shown[0], &a1));
        assert!(Arc::ptr_eq(&v.shown[1], &a2));
        // Section 1 ("work") shown with 1 child; section 6 ("done") shown with 1 mini child.
        assert!(v.sections[1].shown);
        assert_eq!(v.sections[1].body.children().len(), 1);
        assert!(v.sections[6].shown);
        assert_eq!(v.sections[6].body.children().len(), 1);
        assert!(!v.sections[0].shown);
        // Goal chip "v1" rendered.
        assert!(v.goal_chips.contains_key("open|v1"));
    }

    #[test]
    fn inbox_caps_at_five_and_switches_to_rows_above_three() {
        let vref = test_view();
        let mut v = vref.borrow_mut();
        v.cols = 3;
        v.build_wall();

        for i in 0..6 {
            let a = Agent::new(
                Arc::downgrade(&v.hub),
                Meta {
                    id: format!("id-{i}"),
                    title: format!("Task {i}"),
                    cwd: "/tmp/app".into(),
                    ..Default::default()
                },
            );
            {
                let mut inner = a.mu.lock();
                inner.state = State::NeedsYou;
                inner.pending = vec![Arc::new(sb_core::Pending {
                    req_id: format!("req-{i}"),
                    tool: "Bash".into(),
                    summary: "ls".into(),
                    ..Default::default()
                })];
            }
            v.add_tile(&a);
        }
        v.layout_wall();

        // 5 rows + 1 "1 more waiting" bar = 6 children in the inbox body.
        assert!(v.sections[0].shown);
        assert_eq!(v.sections[0].count.prop_str("text").as_deref(), Some("6"));
        assert_eq!(v.sections[0].body.children().len(), 6);
        assert_eq!(
            v.sections[0].more_text.as_ref().unwrap().prop_str("text").as_deref(),
            Some("1 more waiting")
        );
    }

    #[test]
    fn wrap_chips_breaks_lines_at_avail() {
        let rows = wrap_chips(&[100.0, 100.0, 100.0], 220.0, 8.0);
        assert_eq!(rows, vec![[0, 2], [2, 3]]);
        assert!(wrap_chips(&[], 220.0, 8.0).is_empty());
    }

    #[test]
    fn fuzzy_subsequence_match() {
        assert!(fuzzy("new session", "ns"));
        assert!(fuzzy("settings", "stgs"));
        assert!(!fuzzy("settings", "xyz"));
        assert!(fuzzy("anything", ""));
    }

    #[test]
    fn move_sel_and_next_waiting_cycle_through_shown_agents() {
        let vref = test_view();
        let mut v = vref.borrow_mut();
        v.cols = 3;
        v.build_wall();

        let a1 = Agent::new(Arc::downgrade(&v.hub), Meta { id: "1".into(), title: "A".into(), ..Default::default() });
        a1.mu.lock().state = State::Working;
        let a2 = Agent::new(Arc::downgrade(&v.hub), Meta { id: "2".into(), title: "B".into(), ..Default::default() });
        a2.mu.lock().state = State::Done;
        v.add_tile(&a1);
        v.add_tile(&a2);
        v.layout_wall();

        v.move_sel(1);
        assert!(Arc::ptr_eq(v.sel.as_ref().unwrap(), &a1));
        v.move_sel(1);
        assert!(Arc::ptr_eq(v.sel.as_ref().unwrap(), &a2));
        v.move_sel(1);
        assert!(Arc::ptr_eq(v.sel.as_ref().unwrap(), &a1));
        v.move_sel(-1);
        assert!(Arc::ptr_eq(v.sel.as_ref().unwrap(), &a2));
    }

    #[test]
    fn build_empty_and_open_shortcuts_construct_trees() {
        let vref = test_view();
        let mut v = vref.borrow_mut();
        v.body = Some(panel());
        let empty = v.build_empty();
        assert!(!empty.children().is_empty());
        assert_eq!(v.empty_cards.len(), PROVIDERS.len());

        v.open_shortcuts();
        assert!(v.dialog.is_some());
        v.open_palette();
        assert!(v.dialog.is_some());
    }

    #[test]
    fn filter_row_shows_for_multiple_projects_or_operators() {
        let picks = filter_picks(
            &["app".into(), "docs".into()],
            &[sb_core::Operator {
                id: "op1".into(),
                name: "Ford".into(),
                ..Default::default()
            }],
            "app",
            "op1",
        );
        assert_eq!(filter_label(&picks), "app · Ford");

        let vref = test_view();
        let mut v = vref.borrow_mut();
        v.proj_names = vec!["app".into(), "docs".into()];
        let row = v.filter_row_wall(false);
        assert!(row.is_some());
        assert_eq!(row.unwrap().children().len(), 2);
    }
}
