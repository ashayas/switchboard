//! Port of ui_slots.go plus the Hub-reading `ui_data` builder from ui_data.go:
//! loading/mounting scripted UI slots (`header`, `board`, `tile`, `railRow`, `empty`),
//! error fallback notices, `UiActor` adapter for `View`, and `ui_slots_test.go`.

use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};
use std::sync::{Arc, OnceLock};

use caution::{hstack, label, panel, px, vstack, Align, Node, A};
use regex::Regex;
use sb_core::providers::provider_or_claude;
use sb_core::time::{clock, GoTime};
use sb_core::ui_data::{ui_load_sample, ui_load_value, ui_resets, UI_GROUPS};
use sb_core::usage::{limit_keys, limit_name, limit_provider};
use sb_core::{group_of, Agent, Hub, Limits, Settings, Snapshot, State};
use sb_uiscript as uiscript;
use serde_json::{json, Map, Value};

use crate::icons::IC_FAIL;
use crate::measure::icon;
use crate::menubar::answer_agent;
use crate::rail::{last_reply, one_line, project_of};
use crate::ui_render::{render_ui, UiActor};
use crate::view::{
    fill, hub_active_ui, hub_goal_done, hub_goal_sessions, hub_limits, hub_update_ready,
    hub_use_ui, Spend, View, WALL_PAD,
};

pub const SCRIPT_UI_NAME: &str = "scripts";

/// Port of Go `uiMount` (ui_slots.go).
#[derive(Clone, Debug, Default)]
pub struct UiMount {
    pub name: String,
    pub raw: String,
    pub scripted: String,
    pub slots: BTreeMap<String, uiscript::Node>,
    pub err: String,
    pub tick: bool,
    pub inbox: bool,
}

fn ui_elapsed_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"\.elapsed\b").unwrap())
}

pub fn ui_slot_name(slot: &str) -> &'static str {
    match slot {
        "header" => "header",
        "board" => "board",
        "tile" => "tile",
        "railRow" => "rail row",
        "empty" => "empty screen",
        _ => "",
    }
}

/// Port of Go `uiHasType(n, typ)` (ui_slots.go).
pub fn ui_has_type(n: Option<&uiscript::Node>, typ: &str) -> bool {
    let Some(n) = n else {
        return false;
    };
    if n.r#type == typ {
        return true;
    }
    n.kids.iter().any(|k| ui_has_type(k.as_ref(), typ))
}

/// Port of Go `uiRowOf(data, a)` (ui_slots.go).
pub fn ui_row_of(data: &Map<String, Value>, a: &Arc<Agent>) -> Option<Value> {
    let id = a.meta().id;
    data.get("sessions")?
        .as_array()?
        .iter()
        .find(|r| r.get("id").and_then(|v| v.as_str()) == Some(id.as_str()))
        .cloned()
}

/// Port of Go `uiNotice(name, slot, err)` (ui_slots.go).
pub fn ui_notice(name: &str, slot: &str, err: &str) -> Node {
    let text = if slot.is_empty() {
        format!("The {name} interface could not load, so the default shows: {err}")
    } else {
        format!(
            "The {name} interface's {} failed, so the default shows here: {err}",
            ui_slot_name(slot)
        )
    };
    panel()
        .h(28.0)
        .bg("$panelAlt")
        .radius(6.0)
        .border("$stFail", 1.0)
        .tip(&text)
        .no_fade()
        .kids([hstack()
            .gap(8.0)
            .align(Align::Center)
            .anchor(A {
                left: px(10.0),
                right: px(10.0),
                center_y: px(0.0),
                ..A::default()
            })
            .kids([
                icon(IC_FAIL, 12.0, "$stFail"),
                label(&text)
                    .font_size(12.0)
                    .color("$inkDim")
                    .clips()
                    .fill(1.0),
            ])])
}

/// Port of Go `uiNamesIn(set)` (ui_slots.go).
pub fn ui_names_in(set: &Settings) -> Vec<String> {
    let mut names: Vec<String> = set.interfaces.keys().cloned().collect();
    names.sort();
    names
}

/// Port of Go `sameLimits(a, b)` (usage.go).
pub fn same_limits(a: &BTreeMap<String, Limits>, b: &BTreeMap<String, Limits>) -> bool {
    a == b
}

// ---------------------------------------------------------------- ui_data.go (Hub-reading builder)

/// Port of Go `uiViewState` (ui_data.go).
#[derive(Clone, Default)]
pub struct UiViewState {
    pub selected: Option<Arc<Agent>>,
    pub goal: String,
    pub project: String,
    pub columns: i32,
    pub width: f64,
}

/// Port of Go `uiData(h, vs)` (ui_data.go).
pub fn ui_data(h: &Arc<Hub>, vs: UiViewState) -> Map<String, Value> {
    let now = clock::now();
    let now_utc = now.0.with_timezone(&chrono::Utc);
    let all: Vec<(Arc<Agent>, Snapshot)> = h
        .agents()
        .into_iter()
        .map(|a| {
            let s = a.snapshot();
            (a, s)
        })
        .collect();

    let mut shown_idx: Vec<usize> = Vec::new();
    for &g in &UI_GROUPS {
        for (idx, (_, snap)) in all.iter().enumerate() {
            let m = &snap.meta;
            if group_of(snap.state) == g
                && (vs.goal.is_empty() || m.goal == vs.goal)
                && (m.goal == vs.goal || !hub_goal_done(h, &m.goal))
                && (vs.project.is_empty() || project_of(m) == vs.project)
            {
                shown_idx.push(idx);
            }
        }
    }
    let mut keys: HashMap<usize, i32> = HashMap::new();
    for (i, &idx) in shown_idx.iter().enumerate() {
        if i < 9 {
            keys.insert(idx, (i + 1) as i32);
        }
    }
    let rows: Vec<Value> = all
        .iter()
        .enumerate()
        .map(|(idx, (a, snap))| {
            let sel = vs.selected.as_ref().is_some_and(|s| Arc::ptr_eq(s, a));
            ui_session_row(h, snap, *keys.get(&idx).unwrap_or(&0), sel, now)
        })
        .collect();

    let mut sessions = Vec::with_capacity(shown_idx.len());
    let mut groups_map: HashMap<&str, Vec<Value>> =
        UI_GROUPS.iter().map(|&g| (g, Vec::new())).collect();
    for &idx in &shown_idx {
        let row = rows[idx].clone();
        sessions.push(row.clone());
        let g = group_of(all[idx].1.state);
        if let Some(list) = groups_map.get_mut(g) {
            list.push(row);
        }
    }
    let mut groups = Map::new();
    for &g in &UI_GROUPS {
        let key = if g == "ended" { "idle" } else { g };
        groups.insert(
            key.to_string(),
            Value::Array(groups_map.remove(g).unwrap_or_default()),
        );
    }

    let mut by_goal: HashMap<String, Vec<Value>> = HashMap::new();
    let mut goal_names: Vec<String> = Vec::new();
    let mut count: HashMap<&str, usize> = HashMap::new();
    let mut spent = Spend::default();
    for (idx, (_, snap)) in all.iter().enumerate() {
        *count.entry(group_of(snap.state)).or_insert(0) += 1;
        spent.add(snap);
        if !snap.meta.goal.is_empty() {
            if !by_goal.contains_key(&snap.meta.goal) {
                goal_names.push(snap.meta.goal.clone());
            }
            by_goal
                .entry(snap.meta.goal.clone())
                .or_default()
                .push(rows[idx].clone());
        }
    }
    goal_names.sort();
    let goals: Vec<Value> = goal_names
        .into_iter()
        .map(|n| {
            json!({
                "name": n,
                "done": hub_goal_done(h, &n),
                "sessions": by_goal.remove(&n).unwrap_or_default(),
            })
        })
        .collect();

    let load = ui_load_sample(now_utc);
    let version = hub_update_ready(h).trim_start_matches('v').to_string();
    let mut out = Map::new();
    out.insert("sessions".into(), Value::Array(sessions));
    out.insert("groups".into(), Value::Object(groups));
    out.insert("goals".into(), Value::Array(goals));
    out.insert(
        "totals".into(),
        json!({
            "need": *count.get("need").unwrap_or(&0) as f64,
            "work": *count.get("work").unwrap_or(&0) as f64,
            "done": *count.get("done").unwrap_or(&0) as f64,
            "archived": h.archived().len() as f64,
            "spent": spent.known,
            "spentKnown": !spent.unknown(),
            "spentPartial": spent.unknowns && spent.some,
        }),
    );
    out.insert("load".into(), ui_load_value(&load));
    out.insert("limits".into(), Value::Array(ui_limits(&hub_limits(h), now)));
    out.insert(
        "update".into(),
        json!({ "ready": !version.is_empty(), "version": version }),
    );
    out.insert(
        "view".into(),
        json!({
            "columns": vs.columns as f64,
            "width": vs.width,
            "goal": vs.goal,
            "project": vs.project,
        }),
    );
    out
}

/// Port of Go `uiSessionRow(h, s, key, selected, now)` (ui_data.go).
pub fn ui_session_row(
    h: &Arc<Hub>,
    s: &Snapshot,
    key: i32,
    selected: bool,
    now: GoTime,
) -> Value {
    let waiting = s
        .pending
        .first()
        .map(|p| format!("{} {}", p.tool, p.summary).trim().to_string())
        .unwrap_or_default();
    let since = if matches!(s.state, State::Working | State::Starting | State::NeedsYou)
        && !s.turn_from.is_zero()
    {
        (now.0 - s.turn_from.0).num_seconds() as f64
    } else {
        0.0
    };
    json!({
        "id": s.meta.id,
        "title": s.meta.title,
        "agent": provider_or_claude(&s.meta.provider),
        "goal": s.meta.goal,
        "goalDone": hub_goal_done(h, &s.meta.goal),
        "folder": s.meta.cwd,
        "branch": s.branch,
        "state": s.state.to_string(),
        "activity": s.activity,
        "cost": s.cost,
        "waiting": waiting,
        "queued": s.queued.len() as f64,
        "lastReply": one_line(last_reply(&s.entries)),
        "elapsed": since,
        "selected": selected,
        "key": key as f64,
        "host": s.meta.host,
        "hostState": h.hosts().host_state(&s.meta.host).to_string(),
    })
}

/// Port of Go `uiLimits(all, now)` (ui_data.go).
pub fn ui_limits(all: &BTreeMap<String, Limits>, now: GoTime) -> Vec<Value> {
    let now_utc = now.0.with_timezone(&chrono::Utc);
    let mut out = Vec::new();
    for p in limit_keys(all.keys()) {
        let Some(l) = all.get(&p) else {
            continue;
        };
        if !l.has_five && !l.has_week {
            continue;
        }
        let five_resets = if l.five_resets.is_zero() {
            String::new()
        } else {
            ui_resets(Some(l.five_resets.0.with_timezone(&chrono::Utc)), now_utc)
        };
        let week_resets = if l.week_resets.is_zero() {
            String::new()
        } else {
            ui_resets(Some(l.week_resets.0.with_timezone(&chrono::Utc)), now_utc)
        };
        out.push(json!({
            "provider": limit_provider(&p),
            "account": p,
            "name": limit_name(&p),
            "five": l.five,
            "week": l.week,
            "hasFive": l.has_five,
            "hasWeek": l.has_week,
            "fiveResets": five_resets,
            "weekResets": week_resets,
        }));
    }
    out
}

// ---------------------------------------------------------------- ViewActor (UiActor over Weak<RefCell<View>>)

struct ViewActor(Weak<std::cell::RefCell<View>>);

impl ViewActor {
    fn with(&self, f: impl FnOnce(&mut View)) {
        if let Some(v) = self.0.upgrade() {
            f(&mut v.borrow_mut());
        }
    }
}

impl UiActor for ViewActor {
    fn ui_open_session(&self, a: &Arc<Agent>) {
        self.with(|v| v.ui_open_session(a));
    }
    fn ui_new_session(&self) {
        self.with(View::ui_new_session);
    }
    fn ui_focus_input(&self) {
        self.with(View::ui_focus_input);
    }
    fn ui_open_palette(&self) {
        self.with(View::ui_open_palette);
    }
    fn ui_next_waiting(&self) {
        self.with(View::ui_next_waiting);
    }
    fn ui_show_wall(&self) {
        self.with(View::ui_show_wall);
    }
    fn ui_open_settings(&self) {
        self.with(View::ui_open_settings);
    }
    fn ui_answer(&self, a: &Arc<Agent>, allow: bool, always: bool) {
        self.with(|v| v.ui_answer(a, allow, always));
    }
    fn ui_interrupt(&self, a: &Arc<Agent>) {
        self.with(|v| v.ui_interrupt(a));
    }
    fn ui_filter_goal(&self, goal: &str) {
        self.with(|v| v.ui_filter_goal(goal));
    }
    fn ui_clear_filter(&self) {
        self.with(View::ui_clear_filter);
    }
    fn ui_stop_session(&self, a: &Arc<Agent>) {
        self.with(|v| v.ui_stop_session(a));
    }
    fn ui_remove_session(&self, a: &Arc<Agent>) {
        self.with(|v| v.ui_remove_session(a));
    }
    fn ui_mark_goal_done(&self, goal: &str) {
        self.with(|v| v.ui_mark_goal_done(goal));
    }
    fn ui_open_archive(&self) {
        self.with(View::ui_open_archive);
    }
    fn ui_run_command(&self, name: &str) {
        self.with(|v| v.ui_run_command(name));
    }
}

// ---------------------------------------------------------------- View ui_slots methods

impl View {
    pub fn ui_actor(&self) -> Rc<dyn UiActor> {
        Rc::new(ViewActor(self.weak()))
    }

    /// Port of Go `(v *View) loadUI() bool` (ui_slots.go).
    pub fn load_ui(&mut self) -> bool {
        let (name, raw_bytes) = hub_active_ui(&self.hub);
        let raw = String::from_utf8_lossy(&raw_bytes).into_owned();
        let scripted: Vec<String> = self
            .hub
            .scripts()
            .as_any()
            .downcast_ref::<sb_scripts::ScriptHost>()
            .map(|sh| sh.slot_names())
            .unwrap_or_default();
        let key = scripted.join(",");
        if name.is_empty() && scripted.is_empty() {
            let changed = self.ui.is_some();
            self.ui = None;
            return changed;
        }
        if let Some(u) = &self.ui {
            if u.raw == raw
                && u.scripted == key
                && (u.name == name || (name.is_empty() && u.name == SCRIPT_UI_NAME))
            {
                return false;
            }
        }
        let mut m = UiMount {
            name: if name.is_empty() {
                SCRIPT_UI_NAME.to_string()
            } else {
                name.clone()
            },
            raw: raw.clone(),
            scripted: key,
            ..Default::default()
        };
        if !name.is_empty() {
            match uiscript::parse(&raw_bytes) {
                Err(errs) => {
                    m.err = errs.first().cloned().unwrap_or_default();
                    if errs.len() > 1 {
                        m.err.push_str(&format!(" (and {} more)", errs.len() - 1));
                    }
                }
                Ok(ui) => {
                    if let Some(slots) = ui.slots {
                        for (k, v) in slots {
                            if let Some(n) = v {
                                m.slots.insert(k, n);
                            }
                        }
                    }
                    m.tick = ui_elapsed_re().is_match(&m.raw);
                    m.inbox = ui_has_type(m.slots.get("board"), "sb.inbox");
                }
            }
        }
        if let Some(h) = self.hooks.panels.clone() {
            h.overlay_script_slots(self, &mut m, &scripted);
        }
        self.ui = Some(m);
        true
    }

    /// Port of Go `(v *View) uiSlot(slot)` (ui_slots.go).
    pub fn ui_slot(&self, slot: &str) -> Option<&uiscript::Node> {
        self.ui.as_ref()?.slots.get(slot)
    }

    /// Port of Go `(v *View) uiActive()` (ui_slots.go).
    pub fn ui_active(&self) -> bool {
        self.ui.as_ref().is_some_and(|u| !u.slots.is_empty())
    }

    /// Port of Go `(v *View) uiNow()` (ui_slots.go).
    pub fn ui_now(&self) -> Map<String, Value> {
        let w = self.s.as_ref().map(|s| s.viewport().0).unwrap_or(0.0);
        ui_data(
            &self.hub,
            UiViewState {
                selected: self.sel.clone(),
                goal: self.goal.clone(),
                project: self.project.clone(),
                columns: self.cols,
                width: w,
            },
        )
    }

    /// Port of Go `(v *View) uiRenderSession(slot, data, a)` (ui_slots.go).
    pub fn ui_render_session(
        &mut self,
        slot: &str,
        data: &Map<String, Value>,
        a: &Arc<Agent>,
    ) -> anyhow::Result<Node> {
        let Some(row) = ui_row_of(data, a) else {
            anyhow::bail!("no data for session {:?}", a.meta().title);
        };
        let slot_node = self.ui_slot(slot).cloned();
        let act = self.ui_actor();
        render_ui(Some(self), act, slot_node.as_ref(), data, Some(row))
    }

    /// Port of Go `(v *View) refreshUI()` (ui_slots.go).
    pub fn refresh_ui(&mut self) {
        if self.ui.is_none() {
            return;
        }
        self.apply_ui();
    }

    /// Port of Go `(v *View) applyUI()` (ui_slots.go).
    pub fn apply_ui(&mut self) {
        self.ui_limits = hub_limits(&self.hub);
        if let Some(h) = self.hooks.wall.clone() {
            h.layout_wall(self);
        }
        let data = match self.ui_cur.clone() {
            Some(d) => d,
            None if self.ui.is_some() => self.ui_now(),
            None => Map::new(),
        };
        self.mount_header(&data);
        self.mount_empty(&data);
    }

    /// Port of Go `(v *View) mountHeader(data)` (ui_slots.go).
    pub fn mount_header(&mut self, data: &Map<String, Value>) {
        let mut note: Option<Node> = None;
        let mut head: Option<Node> = None;
        if let Some(ui) = self.ui.clone() {
            if !ui.err.is_empty() {
                note = Some(ui_notice(&ui.name, "", &ui.err));
            } else if let Some(slot) = ui.slots.get("header") {
                let act = self.ui_actor();
                match render_ui(Some(self), act, Some(slot), data, None) {
                    Ok(out) => head = Some(out),
                    Err(err) => note = Some(ui_notice(&ui.name, "header", &err.to_string())),
                }
            }
        }
        self.ui_note = note;
        if let Some(h) = self.hooks.panels.clone() {
            h.draw_bar(self);
        } else {
            self.draw_ui_bar_fallback();
        }
        let Some(head_node) = head else {
            if !self.ui_head_on {
                return;
            }
            self.ui_head_on = false;
            if let Some(uh) = self.ui_head.take() {
                uh.remove();
            }
            if let Some(header) = self.header.clone() {
                let stats = if self.slim {
                    self.compact.clone()
                } else {
                    self.stats_row.clone()
                };
                let mut kids = Vec::new();
                if let Some(hb) = self.head_brand.clone() {
                    kids.push(hb);
                }
                if let Some(st) = stats {
                    kids.push(st);
                }
                if let Some(hr) = self.head_right.clone() {
                    kids.push(hr);
                }
                header.h(self.header_h(self.slim)).kids(kids);
            }
            if let Some(park) = &self.ui_park {
                park.clear();
            }
            self.fit_header();
            return;
        };
        if let Some(uh) = self.ui_head.take() {
            uh.remove();
        }
        if !self.ui_head_on {
            self.ui_head_on = true;
            if let Some(park) = &self.ui_park {
                park.h(self.header_h(self.slim));
                if let Some(header) = &self.header {
                    for n in [
                        &self.head_brand,
                        &self.stats_row,
                        &self.compact,
                        &self.head_right,
                    ]
                    .into_iter()
                    .flatten()
                    {
                        if n.parent().as_ref() == Some(header) {
                            park.add(n.clone());
                        }
                    }
                }
            }
        }
        let mut h = self.header_h(false);
        if let Some(x) = head_node.prop_f64("height") {
            if x > 0.0 {
                h = x;
            }
        }
        self.ui_head = Some(head_node.clone());
        self.place_header();
        if let Some(header) = &self.header {
            header.h(h).add(head_node);
        }
    }

    fn draw_ui_bar_fallback(&self) {
        let Some(bar) = &self.ui_bar else {
            return;
        };
        bar.clear();
        if let Some(note) = &self.ui_note {
            bar.h(36.0).add(note.clone().anchor(A {
                left: px(16.0),
                right: px(16.0),
                center_y: px(0.0),
                ..A::default()
            }));
        } else {
            bar.h(0.0);
        }
    }

    /// Port of Go `(v *View) mountEmpty(data)` (ui_slots.go).
    pub fn mount_empty(&mut self, data: &Map<String, Value>) {
        let Some(old) = self.empty.clone() else {
            return;
        };
        let on = old.parent().is_some();
        old.remove();
        let Some(empty_go) = self.empty_go.clone() else {
            return;
        };
        empty_go.remove();
        let mut want = empty_go.clone();
        if let Some(slot) = self.ui_slot("empty").cloned() {
            let ui_name = self
                .ui
                .as_ref()
                .map(|u| u.name.clone())
                .unwrap_or_default();
            let act = self.ui_actor();
            match render_ui(Some(self), act, Some(&slot), data, None) {
                Ok(out) => {
                    want = panel().anchor(fill()).no_fade().kids([out]);
                }
                Err(err) => {
                    want = panel().anchor(fill()).no_fade().kids([
                        empty_go,
                        ui_notice(&ui_name, "empty", &err.to_string()).anchor(A {
                            left: px(WALL_PAD),
                            right: px(WALL_PAD),
                            top: px(WALL_PAD),
                            ..A::default()
                        }),
                    ]);
                }
            }
        }
        self.empty = Some(want.clone());
        if on {
            if let Some(field) = &self.field {
                field.insert(1, want);
            }
        }
    }

    /// Port of Go `(v *View) mountWall(data, notes)` (ui_slots.go).
    pub fn mount_wall(&mut self, data: &Map<String, Value>, notes: Vec<Node>) {
        let Some(slot) = self.ui_slot("board").cloned() else {
            self.show_wall(&notes);
            return;
        };
        let ui_name = self
            .ui
            .as_ref()
            .map(|u| u.name.clone())
            .unwrap_or_default();
        let has_inbox = self.ui.as_ref().is_some_and(|u| u.inbox);
        self.ui_goals = None;
        let act = self.ui_actor();
        let out = match render_ui(Some(self), act, Some(&slot), data, None) {
            Ok(out) => out,
            Err(err) => {
                let mut all = Vec::with_capacity(notes.len() + 1);
                all.push(ui_notice(&ui_name, "board", &err.to_string()));
                all.extend(notes);
                self.show_wall(&all);
                return;
            }
        };
        let Some(wall) = self.wall.clone() else {
            return;
        };
        let holder = wall.add(
            vstack()
                .gap(0.0)
                .align(Align::Stretch)
                .anchor(A {
                    left: px(0.0),
                    right: px(0.0),
                    top: px(0.0),
                    ..A::default()
                })
                .no_fade(),
        );
        if let (Some(wp), Some(ws)) = (&self.wall_park, &self.wall_stack) {
            wp.add(ws.clone());
        }
        if let Some(h) = self.hooks.wall.clone() {
            h.fill_wall(self, &[]);
        }
        if let (Some(ug), Some(goals)) = (&self.ui_goals, &self.goals) {
            ug.add(goals.clone());
        }
        if !has_inbox {
            if let Some(sec0) = self.sections.first() {
                if sec0.node.parent().is_some() {
                    holder
                        .add(vstack().pad(WALL_PAD).align(Align::Stretch))
                        .add(sec0.node.clone());
                }
            }
        }
        holder.add(out);
        self.clear_wall(&holder);
    }

    /// Port of Go `(v *View) showWall(notes)` (ui_slots.go).
    pub fn show_wall(&mut self, notes: &[Node]) {
        if let (Some(wall), Some(ws)) = (self.wall.clone(), self.wall_stack.clone()) {
            if ws.parent().as_ref() != Some(&wall) {
                wall.add(ws.clone());
                self.clear_wall(&ws);
            }
        }
        if let Some(h) = self.hooks.wall.clone() {
            h.fill_wall(self, notes);
        }
    }

    /// Port of Go `(v *View) clearWall(keep)` (ui_slots.go).
    pub fn clear_wall(&self, keep: &Node) {
        let Some(wall) = &self.wall else {
            return;
        };
        let park_parent = self.wall_park.as_ref().and_then(|wp| wp.parent());
        for k in wall.children() {
            if &k != keep && park_parent.as_ref() != Some(&k) {
                k.remove();
            }
        }
    }

    /// Port of Go `(v *View) limitsMoved()` (ui_slots.go).
    pub fn limits_moved(&self) -> bool {
        !same_limits(&hub_limits(&self.hub), &self.ui_limits)
    }

    /// Port of Go `(v *View) uiNames()` (ui_slots.go).
    pub fn ui_names(&self) -> Vec<String> {
        ui_names_in(&self.set)
    }

    /// Port of Go `(v *View) useUI(name)` (ui_slots.go).
    pub fn use_ui(&self, name: &str) {
        let name = name.to_string();
        hub_use_ui(&self.hub, move |s| s.interface = name);
    }

    // ---- UiActor methods on View (ui_slots.go)

    pub fn ui_open_session(&mut self, a: &Arc<Agent>) {
        if let Some(h) = self.hooks.wall.clone() {
            h.select_agent(self, a);
        } else {
            self.sel = Some(a.clone());
        }
        if let Some(h) = self.hooks.focus.clone() {
            h.open_focus(self, a);
        }
    }

    pub fn ui_new_session(&mut self) {
        if let Some(h) = self.hooks.wall.clone() {
            h.open_new(self);
        }
    }

    pub fn ui_focus_input(&mut self) {
        self.focus_input();
    }

    pub fn ui_open_palette(&mut self) {
        if let Some(h) = self.hooks.settings.clone() {
            h.open_palette(self);
        }
    }

    pub fn ui_next_waiting(&mut self) {
        if let Some(h) = self.hooks.wall.clone() {
            h.next_waiting(self);
        }
    }

    pub fn ui_show_wall(&mut self) {
        if let Some(h) = self.hooks.focus.clone() {
            h.close_focus(self);
        }
    }

    pub fn ui_open_settings(&mut self) {
        if let Some(h) = self.hooks.settings.clone() {
            h.open_settings(self);
        }
    }

    pub fn ui_interrupt(&self, a: &Arc<Agent>) {
        a.drv().interrupt(a);
    }

    pub fn ui_filter_goal(&mut self, goal: &str) {
        if !goal.is_empty() {
            if let Some(h) = self.hooks.wall.clone() {
                h.filter_goal(self, goal);
            } else {
                self.goal = goal.to_string();
            }
        }
    }

    pub fn ui_clear_filter(&mut self) {
        self.clear_filter();
    }

    pub fn ui_stop_session(&mut self, a: &Arc<Agent>) {
        if let Some(h) = self.hooks.wall.clone() {
            h.confirm_end(self, a);
        } else {
            self.show_dialog(caution::dialog("End session?"));
        }
    }

    pub fn ui_remove_session(&mut self, a: &Arc<Agent>) {
        if let Some(h) = self.hooks.wall.clone() {
            h.confirm_remove(self, a);
        } else {
            self.show_dialog(caution::dialog("Remove session?"));
        }
    }

    pub fn ui_open_archive(&mut self) {
        if let Some(h) = self.hooks.wall.clone() {
            h.open_archived(self);
        }
    }

    pub fn ui_run_command(&mut self, name: &str) {
        if let Some(h) = self.hooks.panels.clone() {
            h.run_command(self, name);
        }
    }

    pub fn ui_answer(&self, a: &Arc<Agent>, allow: bool, always: bool) {
        let s = a.snapshot();
        let Some(p) = s.pending.first() else {
            return;
        };
        if !p.questions.is_empty() || p.tool == "ExitPlanMode" {
            return;
        }
        answer_agent(a, &p.req_id, allow, always && p.can_always, &BTreeMap::new());
    }

    pub fn ui_mark_goal_done(&mut self, goal: &str) {
        if goal.is_empty()
            || hub_goal_sessions(&self.hub, goal).is_empty()
            || hub_goal_done(&self.hub, goal)
        {
            return;
        }
        if let Some(h) = self.hooks.wall.clone() {
            h.confirm_goal_done(self, goal, true);
        } else {
            self.show_dialog(caution::dialog(format!("Mark {goal} done?")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_render::test_helpers::{ui_texts, wall_session};
    use crate::view::{park, Section, ViewRef, WallHooks, WallSlot, WALL_PARK_H};
    use caution::{dock_panel, rich_text, scroll, text_field};
    use chrono::Duration as ChronoDuration;
    use sb_core::{Meta, Pending};

    const UI_SLOTS_ALL: &str = r#"{
      "name": "Everything",
      "slots": {
        "header": {"type": "hstack", "kids": [{"type": "label", "text": "HEAD {{totals.need}} need"}]},
        "board": {"type": "vstack", "kids": [
          {"type": "label", "text": "BOARD"},
          {"type": "label", "each": "sessions", "as": "x", "text": "B {{x.title}}"}
        ]},
        "tile": {"type": "panel", "kids": [{"type": "label", "text": "TILE {{s.title}}"}]},
        "railRow": {"type": "hstack", "onClick": {"action": "open_session", "session": "{{s.id}}"},
          "kids": [{"type": "label", "text": "ROW {{s.title}}"}]},
        "empty": {"type": "label", "text": "EMPTY"}
      }
    }"#;

    const UI_SLOTS_BROKEN: &str = r#"{
      "name": "Broken",
      "slots": {
        "header": {"type": "sb.stateDot", "props": {"session": "nobody"}},
        "board": {"type": "sb.stateDot", "props": {"session": "nobody"}},
        "tile": {"type": "sb.stateDot", "props": {"session": "nobody"}},
        "railRow": {"type": "sb.stateDot", "props": {"session": "nobody"}},
        "empty": {"type": "sb.stateDot", "props": {"session": "nobody"}}
      }
    }"#;

    /// Minimal `WallHooks` matching Go's `buildWall` / `layoutWall` / `fillWall` contract for
    /// `ui_slots_test.go` (so `ui_slots` tests run independently of `ui-wall`).
    struct TestWallHooks;

    impl WallHooks for TestWallHooks {
        fn build_wall(&self, v: &mut View) -> Node {
            v.wall_park = Some(panel().h(WALL_PARK_H));
            v.goals = Some(vstack().gap(8.0).align(Align::Start));
            v.sections.clear();
            let mut kids = Vec::new();
            for &g in &UI_GROUPS {
                let body = vstack().gap(8.0);
                let head = hstack().kids([label(sb_core::state_word(g).to_uppercase())]);
                let node = vstack().kids([head.clone(), body.clone()]);
                v.sections.push(Section {
                    key: g.into(),
                    title: sb_core::state_word(g).into(),
                    head,
                    body,
                    count: label("0"),
                    node,
                    more: None,
                    more_text: None,
                    slot: WallSlot::new(),
                    inbox: g == "need",
                    shown: false,
                });
            }
            let ws = vstack().gap(12.0).align(Align::Stretch);
            for sec in &v.sections {
                kids.push(sec.slot.box_.clone());
            }
            ws.kids(kids);
            v.wall_stack = Some(ws.clone());
            ws
        }

        fn layout_wall(&self, v: &mut View) {
            let disp = v.order.clone();
            v.shown = disp.clone();
            v.ui_cur = None;
            let mut tiles: HashMap<u64, Node> = HashMap::new();
            let mut notes: Vec<Node> = Vec::new();
            if v.ui_active() {
                let data = v.ui_now();
                if v.ui_slot("tile").is_some() {
                    let mut first = String::new();
                    for a in &disp {
                        match v.ui_render_session("tile", &data, a) {
                            Ok(n) => {
                                tiles.insert(a.uid, n);
                            }
                            Err(e) => {
                                if first.is_empty() {
                                    first = e.to_string();
                                }
                            }
                        }
                    }
                    if !first.is_empty() {
                        let name = v.ui.as_ref().map(|u| u.name.clone()).unwrap_or_default();
                        notes.push(ui_notice(&name, "tile", &first));
                    }
                }
                v.ui_cur = Some(data);
            }
            // Populate goals strip
            if let Some(goals) = &v.goals {
                goals.clear();
                let mut seen = Vec::new();
                for a in &disp {
                    let g = a.meta().goal;
                    if !g.is_empty() && !seen.contains(&g) {
                        seen.push(g.clone());
                        goals.add(label(g));
                    }
                }
            }
            // Populate sections
            for sec in &mut v.sections {
                sec.body.clear();
                sec.shown = false;
                for a in &disp {
                    let snap = a.snapshot();
                    if group_of(snap.state) == sec.key {
                        sec.shown = true;
                        let n = tiles
                            .get(&a.uid)
                            .cloned()
                            .unwrap_or_else(|| label(&snap.meta.title));
                        sec.body.add(n);
                    }
                }
                if sec.shown {
                    if sec.node.parent().is_none() {
                        sec.slot.box_.add(sec.node.clone());
                    }
                } else {
                    sec.node.remove();
                }
            }
            if let Some(data) = v.ui_cur.clone() {
                v.mount_wall(&data, notes);
            } else {
                v.show_wall(&notes);
            }
        }

        fn fill_wall(&self, v: &mut View, notes: &[Node]) {
            let Some(ws) = v.wall_stack.clone() else {
                return;
            };
            ws.clear();
            for n in notes {
                ws.add(n.clone());
            }
            if let Some(g) = &v.goals {
                if !g.children().is_empty() && v.ui_goals.is_none() {
                    ws.add(g.clone());
                }
            }
            for sec in &v.sections {
                if sec.shown {
                    ws.add(sec.slot.box_.clone());
                }
            }
        }

        fn confirm_end(&self, v: &mut View, _a: &Arc<Agent>) {
            v.show_dialog(caution::dialog("End session?"));
        }

        fn confirm_remove(&self, v: &mut View, _a: &Arc<Agent>) {
            v.show_dialog(caution::dialog("Remove session?"));
        }

        fn confirm_goal_done(&self, v: &mut View, goal: &str, _done: bool) {
            v.show_dialog(caution::dialog(format!("Mark {goal} done?")));
        }
    }

    struct SlotWorld {
        h: Arc<Hub>,
        v: ViewRef,
        #[allow(dead_code)]
        arthur: Option<Arc<Agent>>,
        ford: Option<Arc<Agent>>,
    }

    fn slot_fixture(sessions: bool, ifaces: &[(&str, &str)], on: &str) -> SlotWorld {
        let now = GoTime::now();
        let h = Hub::new(BTreeMap::new(), "");
        let mut arthur = None;
        let mut ford = None;
        if sessions {
            let a = wall_session(
                &h,
                Meta {
                    title: "Arthur".into(),
                    provider: "claude".into(),
                    cwd: "/earth".into(),
                    goal: "Find the Question".into(),
                    ..Default::default()
                },
            );
            {
                let mut i = a.mu.lock();
                i.state = State::NeedsYou;
                i.turn_from = GoTime(now.0 - ChronoDuration::minutes(1));
                i.pending.push(Arc::new(Pending {
                    req_id: "tea".into(),
                    tool: "Bash".into(),
                    summary: "make tea".into(),
                    ..Default::default()
                }));
            }
            let f = wall_session(
                &h,
                Meta {
                    title: "Ford".into(),
                    provider: "codex".into(),
                    cwd: "/betelgeuse".into(),
                    ..Default::default()
                },
            );
            f.mu.lock().state = State::Working;
            arthur = Some(a);
            ford = Some(f);
        }
        {
            let mut hi = h.mu.lock();
            hi.settings.interfaces.clear();
            for (k, raw) in ifaces {
                let val: Value = serde_json::from_str(raw).unwrap();
                hi.settings.interfaces.insert((*k).into(), val);
            }
            hi.settings.interface = on.into();
        }
        let v = View::new(None, h.clone(), false);
        {
            let mut vb = v.borrow_mut();
            vb.cols = 3;
            vb.install_wall_hooks(Rc::new(TestWallHooks));
            let ws = TestWallHooks.build_wall(&mut vb);
            let wp = vb.wall_park.clone().unwrap();
            let wall = scroll().kids([ws, park(wp)]);
            let empty_go = vstack().kids([label("No sessions yet")]);
            let field = panel().kids([panel(), wall.clone()]);
            let head_brand = hstack().kids([label("Switchboard")]);
            let head_right = hstack();
            let stats_row = hstack().kids([label("Need you")]);
            let compact = rich_text(Vec::<caution::Span>::new());
            let ui_bar = panel().h(0.0);
            let ui_park = panel();
            let rule = panel();
            let header = panel().kids([
                park(ui_park.clone()),
                head_brand.clone(),
                stats_row.clone(),
                head_right.clone(),
            ]);
            let body = panel().kids([field.clone()]);
            let root = dock_panel().kids([header.clone(), ui_bar.clone(), rule.clone(), body.clone()]);
            vb.wall = Some(wall);
            vb.empty_go = Some(empty_go.clone());
            vb.empty = Some(empty_go);
            vb.field = Some(field);
            vb.head_brand = Some(head_brand);
            vb.head_right = Some(head_right);
            vb.stats_row = Some(stats_row);
            vb.compact = Some(compact);
            vb.ui_bar = Some(ui_bar);
            vb.ui_park = Some(ui_park);
            vb.rule = Some(rule);
            vb.header = Some(header);
            vb.body = Some(body);
            vb.root = Some(root);
            vb.cmd = Some(text_field(""));
            for a in h.agents() {
                vb.add_tile(&a);
            }
            vb.load_ui();
            TestWallHooks.layout_wall(&mut vb);
            vb.sync_empty();
            vb.refresh_ui();
        }
        SlotWorld { h, v, arthur, ford }
    }

    impl SlotWorld {
        fn open_rail(&self, a: &Arc<Agent>) {
            let mut vb = self.v.borrow_mut();
            vb.focus.set(a.clone());
            vb.build_shell();
            vb.layout_rail();
        }
    }

    fn wall_kids(v: &View) -> Vec<Node> {
        let park_parent = v.wall_park.as_ref().and_then(|wp| wp.parent());
        v.wall
            .as_ref()
            .unwrap()
            .children()
            .into_iter()
            .filter(|n| park_parent.as_ref() != Some(n))
            .collect()
    }

    fn wall_texts(v: &View) -> Vec<String> {
        let mut out = Vec::new();
        for n in wall_kids(v) {
            out.extend(ui_texts(&n));
        }
        out
    }

    fn has_text(texts: &[String], sub: &str) -> bool {
        texts.iter().any(|s| s.contains(sub))
    }

    fn count_text(texts: &[String], sub: &str) -> usize {
        texts.iter().filter(|s| s.contains(sub)).count()
    }

    #[test]
    fn ui_slots_an_interface_replaces_every_slot() {
        let w = slot_fixture(true, &[("Everything", UI_SLOTS_ALL)], "Everything");
        {
            let v = w.v.borrow();
            let head = ui_texts(v.header.as_ref().unwrap());
            assert!(has_text(&head, "HEAD 1 need"), "header: {head:?}");
            assert_ne!(v.head_brand.as_ref().unwrap().parent(), v.header);
            assert_ne!(v.stats_row.as_ref().unwrap().parent(), v.header);
            let wall = wall_texts(&v);
            assert!(
                has_text(&wall, "BOARD") && has_text(&wall, "B Arthur") && has_text(&wall, "B Ford"),
                "board: {wall:?}"
            );
            assert_eq!(count_text(&wall, "NEEDS YOU"), 1, "wall: {wall:?}");
            assert_eq!(wall[0], "NEEDS YOU");
            assert_eq!(v.ui_bar.as_ref().unwrap().prop_f64("height"), Some(0.0));
        }
        w.open_rail(w.ford.as_ref().unwrap());
        let v = w.v.borrow();
        let rail = ui_texts(v.rail_list.as_ref().unwrap());
        assert!(
            has_text(&rail, "ROW Arthur") && has_text(&rail, "ROW Ford"),
            "rail: {rail:?}"
        );
    }

    #[test]
    fn ui_slots_a_failing_slot_falls_back_with_a_notice() {
        let w = slot_fixture(true, &[("Broken", UI_SLOTS_BROKEN)], "Broken");
        {
            let v = w.v.borrow();
            let bar = ui_texts(v.ui_bar.as_ref().unwrap());
            assert!(has_text(&bar, "Broken interface's header failed"), "bar: {bar:?}");
            assert_eq!(v.head_brand.as_ref().unwrap().parent(), v.header);
            let wall = wall_texts(&v);
            assert!(
                has_text(&wall, "interface's board failed")
                    && has_text(&wall, r#"no session "nobody""#)
                    && has_text(&wall, "Ford")
                    && has_text(&wall, "NEEDS YOU"),
                "board: {wall:?}"
            );
        }
        w.open_rail(w.ford.as_ref().unwrap());
        {
            let v = w.v.borrow();
            let rail = ui_texts(v.rail_list.as_ref().unwrap());
            assert_eq!(count_text(&rail, "interface's rail row failed"), 1, "rail: {rail:?}");
            assert!(has_text(&rail, "Ford"), "rail: {rail:?}");
        }

        let tiles = slot_fixture(
            true,
            &[(
                "Broken",
                r#"{"name": "Broken", "slots": {"tile": {"type": "sb.stateDot", "props": {"session": "nobody"}}}}"#,
            )],
            "Broken",
        );
        let tw = wall_texts(&tiles.v.borrow());
        assert_eq!(count_text(&tw, "interface's tile failed"), 1, "tile: {tw:?}");
        assert!(has_text(&tw, "Ford"), "tile: {tw:?}");

        let empty = slot_fixture(false, &[("Broken", UI_SLOTS_BROKEN)], "Broken");
        let texts = ui_texts(empty.v.borrow().field.as_ref().unwrap());
        assert!(
            has_text(&texts, "interface's empty screen failed")
                && has_text(&texts, "No sessions yet"),
            "empty: {texts:?}"
        );
    }

    #[test]
    fn ui_slots_an_interface_that_does_not_parse_shows_default_with_a_notice() {
        let w = slot_fixture(
            true,
            &[(
                "Bad",
                r#"{"name": "Bad", "slots": {"board": {"type": "marquee"}}}"#,
            )],
            "Bad",
        );
        let v = w.v.borrow();
        let bar = ui_texts(v.ui_bar.as_ref().unwrap());
        assert!(
            has_text(&bar, "The Bad interface could not load") && has_text(&bar, "marquee"),
            "bar: {bar:?}"
        );
        let kids = wall_kids(&v);
        assert_eq!(kids.len(), 1);
        assert_eq!(&kids[0], v.wall_stack.as_ref().unwrap());
    }

    #[test]
    fn ui_slots_dangerous_actions_ask_first() {
        let w = slot_fixture(true, &[], "");
        let ford = w.ford.clone().unwrap();
        let acts: [(&str, Box<dyn Fn(&mut View)>); 3] = [
            ("stop", Box::new({ let f = ford.clone(); move |v| v.ui_stop_session(&f) })),
            ("remove", Box::new({ let f = ford.clone(); move |v| v.ui_remove_session(&f) })),
            ("goal", Box::new(|v| v.ui_mark_goal_done("Find the Question"))),
        ];
        for (name, act) in acts {
            let mut v = w.v.borrow_mut();
            v.close_dialog();
            act(&mut v);
            assert!(v.dialog.is_some(), "{name} acted without a confirm dialog");
        }
        assert!(!hub_goal_done(&w.h, "Find the Question"));
        assert!(w.h.agents().iter().any(|a| Arc::ptr_eq(a, &ford)));
        {
            let mut v = w.v.borrow_mut();
            v.close_dialog();
            v.ui_mark_goal_done("No such goal");
            assert!(v.dialog.is_none(), "a goal that is gone should do nothing");
        }
    }

    #[test]
    fn ui_slots_goals() {
        let plain = slot_fixture(true, &[("Everything", UI_SLOTS_ALL)], "Everything");
        assert!(
            !has_text(&wall_texts(&plain.v.borrow()), "Find the Question"),
            "a board with no sb.goals should have no goals strip"
        );
        let ui = r#"{"name": "Goals", "slots": {"board": {"type": "vstack", "kids": [{"type": "label", "text": "BOARD"}, {"type": "sb.goals"}]}}}"#;
        let w = slot_fixture(true, &[("Goals", ui)], "Goals");
        TestWallHooks.layout_wall(&mut w.v.borrow_mut());
        let wall = wall_texts(&w.v.borrow());
        assert_eq!(
            count_text(&wall, "Find the Question"),
            1,
            "sb.goals should show the goals strip once: {wall:?}"
        );
    }
}
