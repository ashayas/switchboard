//! ui_tools.go: the get_ui, save_ui, use_ui, and delete_ui tools.

use crate::gojson;
use crate::text::{go_quote, last_reply, one_line};
use sb_core::hub::Hub;
use sb_core::types::{group_of, Settings, State};
use sb_core::ui_data::{ui_load_sample, ui_load_value, ui_resets, UI_GROUPS};
use sb_uiscript::{
    self, Field, Interface, Kind, Node, PropKind, Scope, ACTIONS, ALIGNS, ANCHORS, ARG_COMMAND,
    ARG_GOAL, ARG_SESSION, COMMON_PROPS, COMPONENTS, COMPONENT_NEEDS_SESSION, CONTAINERS,
    DEFAULT_NAME, HEX, MAX_BYTES, MAX_INTERFACES, NATIVE_TYPES, ROOT_FIELD, SESSION_SLOTS,
    SIZE_PROPS, TEXT_TYPES, TOK_REF, TYPE_PROPS,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Go `uiMaxNodes` (ui_render.go).
pub const UI_MAX_NODES: usize = 2000;

pub fn ui_slot_role(slot: &str) -> &'static str {
    match slot {
        "header" => "the title bar row",
        "board" => "the wall under the header",
        "tile" => "one session's card on the wall; s is the session",
        "railRow" => "one session's row in the side rail; s is the session",
        "empty" => "what shows with no sessions",
        _ => "",
    }
}

pub fn ui_component_role(comp: &str) -> &'static str {
    match comp {
        "sb.tile" => "the default session tile",
        "sb.sprite" => "the busy animation",
        "sb.activity" => "the activity strip",
        "sb.stateDot" => "the session's state icon",
        "sb.inbox" => "the Needs-you cards; a wall without one gets the Go inbox at the top",
        "sb.limits" => "the usage limits bar",
        "sb.goals" => "the goals strip: a chip per goal that filters the wall to it, a chip for the done goals, and an N archived chip that opens the archive; a board without one has no goals strip",
        _ => "",
    }
}

pub fn ui_prop_kind_doc(kind: PropKind) -> &'static str {
    match kind {
        PropKind::Num => "number",
        PropKind::Bool => "true or false",
        PropKind::Colour => "color: a theme token such as $accent, or #rrggbb",
        PropKind::Text => "text, may hold {{path}}",
        PropKind::Align => "start, center, end or stretch",
        PropKind::Anchor => "fill, center, top, bottom, left or right",
        PropKind::Columns => "number of columns",
        PropKind::Fraction => "number from 0 to 1",
        PropKind::DataURI => "image data URI",
        PropKind::TableColumns => r#"list of columns, each {"title": text, "width": pixels or "weight": share of the rest, "align": start, center, end or stretch}"#,
    }
}

/// Go `uiArgJSON`: accepts a JSON string or a JSON object and returns canonical bytes.
pub fn ui_arg_json(v: Option<&Value>) -> Result<Vec<u8>, String> {
    match v {
        None | Some(Value::Null) => Err("an interface is required".into()),
        Some(Value::String(s)) => {
            let probe: Map<String, Value> = serde_json::from_str(s)
                .map_err(|e| format!("invalid interface JSON: {e}"))?;
            Ok(gojson::marshal_value(&Value::Object(probe)).into_bytes())
        }
        Some(o @ Value::Object(_)) => Ok(gojson::marshal_value(o).into_bytes()),
        Some(_) => Err("the interface must be a JSON object".into()),
    }
}

/// Go `uiFieldDoc`.
pub fn ui_field_doc(f: &Field) -> Value {
    match f.kind {
        Kind::Str => json!("text"),
        Kind::Num => json!("number"),
        Kind::Money => json!("dollars"),
        Kind::Bool => json!("bool"),
        Kind::List => {
            let item = f.item.as_deref().map(ui_field_doc).unwrap_or(Value::Null);
            Value::Array(vec![item])
        }
        Kind::Obj => {
            let mut out = Map::new();
            for (k, sub) in &f.fields {
                out.insert(k.clone(), ui_field_doc(sub));
            }
            Value::Object(out)
        }
    }
}

/// Go `uiGuide`.
pub fn ui_guide(hub: &Arc<Hub>, set: &Settings) -> Value {
    let (mut active, _) = hub.active_ui();
    let on = if set.interface.is_empty() {
        DEFAULT_NAME.to_string()
    } else {
        set.interface.clone()
    };
    if active.is_empty() {
        active = DEFAULT_NAME.to_string();
    }

    let saved: Value = if set.interfaces.is_empty() {
        Value::Null
    } else {
        let mut list = Vec::new();
        for (n, raw) in &set.interfaces {
            let bytes = gojson::marshal_value(raw);
            let slots: Vec<String> = raw
                .get("slots")
                .and_then(Value::as_object)
                .map(|m| {
                    let mut ks: Vec<String> = m.keys().cloned().collect();
                    ks.sort();
                    ks
                })
                .unwrap_or_default();
            list.push(json!({
                "name": n,
                "on": n == &set.interface,
                "bytes": bytes.len(),
                "slots": slots,
            }));
        }
        Value::Array(list)
    };

    let slots: Vec<Value> = ["header", "board", "tile", "railRow", "empty"]
        .iter()
        .map(|s| json!({"slot": s, "replaces": ui_slot_role(s)}))
        .collect();

    let mut props = Map::new();
    for (k, kind) in COMMON_PROPS.iter() {
        props.insert((*k).to_string(), json!(ui_prop_kind_doc(*kind)));
    }

    let mut type_props = Map::new();
    for (t, ps) in TYPE_PROPS.iter() {
        let mut inner = Map::new();
        for (k, kind) in ps {
            inner.insert((*k).to_string(), json!(ui_prop_kind_doc(*kind)));
        }
        type_props.insert((*t).to_string(), Value::Object(inner));
    }

    let actions: Vec<Value> = ACTIONS
        .iter()
        .map(|(a, kind)| {
            let takes = match *kind {
                ARG_SESSION => "session",
                ARG_GOAL => "goal",
                ARG_COMMAND => "command, the name of a script command",
                _ => "",
            };
            json!({"action": a, "takes": takes})
        })
        .collect();

    let comps: Vec<Value> = COMPONENTS
        .keys()
        .map(|c| {
            let mut cprops: Vec<&str> = SIZE_PROPS.keys().copied().collect();
            cprops.sort();
            if COMPONENT_NEEDS_SESSION.contains_key(c) {
                cprops.push("session");
            }
            json!({"type": c, "draws": ui_component_role(c), "props": cprops})
        })
        .collect();

    let native_types: Vec<&str> = NATIVE_TYPES.keys().copied().collect();
    let containers: Vec<&str> = CONTAINERS.keys().copied().collect();
    let text_types: Vec<&str> = TEXT_TYPES.keys().copied().collect();

    json!({
        "on": on,
        "showing": active,
        "saved": saved,
        "format": {
            "interface": r#"{"name": "...", "slots": {"<slot>": <node>}}"#,
            "node": r#"{"type", "props", "kids", "text", "each", "as", "if", "onClick"}"#,
            "types": native_types,
            "containers": containers,
            "textTypes": text_types,
            "props": props,
            "typeProps": type_props,
            "bindings": "{{path}} puts a value in a string. each names a list path and repeats the node once per item, bound to the name in as. if keeps the node when a condition holds: a path, !path, or a path compared to a number or quoted string with ==, !=, < or >, joined with && or ||.",
            "onClick": r#"{"action": "...", "session": "{{s.id}}"}, {"action": "...", "goal": "..."} or {"action": "run_command", "command": "standup"}"#,
            "table": "aligned columns with one row per item. props.columns sets each column; kids are the cells, one per column, and may be any node. each and as give the rows and if filters them. onClick runs for the clicked row. header (default true) shows the titles; rowHeight (default 32) is the least row height; gap is the space between columns; align is the default column alignment. A table spans a stretching vstack or a grid cell. In a panel it spans unless it has width. Elsewhere it is as wide as its columns, with 120 px per unit of weight, unless it has width or fill. A row is rowHeight or its tallest one-line cell, whichever is taller, and cuts off wrapped text, so raise rowHeight for richtext. A cell cannot have each.",
            "tableExample": r#"{"type": "table", "each": "sessions", "as": "s", "props": {"columns": [{"width": 24, "align": "center"}, {"title": "Title", "weight": 3}, {"title": "Agent", "width": 80}, {"title": "Elapsed", "width": 70, "align": "end"}]}, "onClick": {"action": "open_session", "session": "{{s.id}}"}, "kids": [{"type": "sb.stateDot", "props": {"session": "{{s.id}}"}}, {"type": "label", "text": "{{s.title}}"}, {"type": "label", "text": "{{s.agent}}"}, {"type": "label", "text": "{{s.elapsed}}s"}]}"#,
            "limits": format!("{} KB per interface, {} interfaces, {} nodes per rendered slot", MAX_BYTES >> 10, MAX_INTERFACES, UI_MAX_NODES),
        },
        "slots": slots,
        "data": ui_field_doc(&ROOT_FIELD),
        "actions": actions,
        "components": comps,
    })
}

/// Builds the data map for `ui_dry_render` (port of `ui_data.go` `uiData`).
pub fn build_ui_data(hub: &Arc<Hub>, columns: i64, width: f64) -> Map<String, Value> {
    let now = sb_core::time::clock::now();
    let now_utc = now.0.with_timezone(&chrono::Utc);
    let agents = hub.agents();
    let done_goals = hub.mu.lock().done_goals.clone();
    let goal_done = |g: &str| !g.is_empty() && done_goals.contains_key(g);

    struct Row {
        snap: sb_core::agent::Snapshot,
        val: Value,
    }

    let mut all: Vec<Row> = agents
        .iter()
        .map(|a| Row { snap: a.snapshot(), val: Value::Null })
        .collect();

    let mut shown_idx: Vec<usize> = Vec::new();
    for g in UI_GROUPS {
        for (idx, r) in all.iter().enumerate() {
            let m = &r.snap.meta;
            if group_of(r.snap.state) == g && !goal_done(&m.goal) {
                shown_idx.push(idx);
            }
        }
    }

    let mut keys: BTreeMap<usize, i64> = BTreeMap::new();
    for (pos, &idx) in shown_idx.iter().enumerate() {
        if pos < 9 {
            keys.insert(idx, (pos + 1) as i64);
        }
    }

    let hosts_hub = hub.hosts();
    for (idx, r) in all.iter_mut().enumerate() {
        let s = &r.snap;
        let waiting = if let Some(p) = s.pending.first() {
            format!("{} {}", p.tool, p.summary).trim().to_string()
        } else {
            String::new()
        };
        let since = if matches!(s.state, State::Working | State::Starting | State::NeedsYou)
            && !s.turn_from.is_zero()
        {
            (now.0 - s.turn_from.0).num_seconds() as f64
        } else {
            0.0
        };
        let agent_name = if s.meta.provider.is_empty() {
            "claude"
        } else {
            &s.meta.provider
        };
        let host_state = hosts_hub.host_state(&s.meta.host).to_string();
        r.val = json!({
            "id": s.meta.id,
            "title": s.meta.title,
            "agent": agent_name,
            "goal": s.meta.goal,
            "goalDone": goal_done(&s.meta.goal),
            "folder": s.meta.cwd,
            "branch": s.branch,
            "state": s.state.to_string(),
            "activity": s.activity,
            "cost": s.cost,
            "waiting": waiting,
            "queued": s.queued.len() as f64,
            "lastReply": one_line(&last_reply(&s.entries)),
            "elapsed": since,
            "selected": false,
            "key": *keys.get(&idx).unwrap_or(&0) as f64,
            "host": s.meta.host,
            "hostState": host_state,
        });
    }

    let mut sessions = Vec::new();
    let mut groups_map: BTreeMap<&str, Vec<Value>> =
        UI_GROUPS.iter().map(|g| (*g, Vec::new())).collect();
    for &idx in &shown_idx {
        let g = group_of(all[idx].snap.state);
        sessions.push(all[idx].val.clone());
        if let Some(list) = groups_map.get_mut(g) {
            list.push(all[idx].val.clone());
        }
    }
    let mut groups = Map::new();
    for (g, list) in groups_map {
        let key = if g == "ended" { "idle" } else { g };
        groups.insert(key.to_string(), Value::Array(list));
    }

    let mut by_goal: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    let mut spent_known = 0.0_f64;
    let mut spent_some = false;
    let mut spent_unknowns = false;
    for r in &all {
        *count.entry(group_of(r.snap.state)).or_default() += 1;
        if r.snap.cost_unknown {
            spent_unknowns = true;
        } else {
            spent_known += r.snap.cost;
            spent_some = true;
        }
        if !r.snap.meta.goal.is_empty() {
            by_goal.entry(r.snap.meta.goal.clone()).or_default().push(r.val.clone());
        }
    }
    let goals: Vec<Value> = by_goal
        .into_iter()
        .map(|(n, list)| json!({"name": n, "done": goal_done(&n), "sessions": list}))
        .collect();

    let load = ui_load_sample(now_utc);
    let version = hub.mu.lock().update_tag.trim_start_matches('v').to_string();
    let limits_map = hub.mu.lock().limits.clone();
    let limit_entry = |prov: &str| {
        let l = limits_map.get(prov).cloned().unwrap_or_default();
        let five_resets = if l.five_resets.is_zero() {
            None
        } else {
            Some(l.five_resets.0.with_timezone(&chrono::Utc))
        };
        let week_resets = if l.week_resets.is_zero() {
            None
        } else {
            Some(l.week_resets.0.with_timezone(&chrono::Utc))
        };
        json!({
            "known": !l.read.is_zero(),
            "five": l.five,
            "week": l.week,
            "fiveResets": ui_resets(five_resets, now_utc),
            "weekResets": ui_resets(week_resets, now_utc),
        })
    };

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
            "archived": hub.archived().len() as f64,
            "spent": spent_known,
            "spentKnown": !(spent_unknowns && !spent_some),
            "spentPartial": spent_unknowns && spent_some,
        }),
    );
    out.insert("load".into(), ui_load_value(&load));
    out.insert("limits".into(), json!({"claude": limit_entry("claude"), "codex": limit_entry("codex")}));
    out.insert("update".into(), json!({"ready": !version.is_empty(), "version": version}));
    out.insert("view".into(), json!({"columns": columns as f64, "width": width, "goal": "", "project": ""}));
    out
}

/// Go `uiDryRender`: dry-evaluates every slot of `ui` against the Hub's current
/// data, checking bindings, component session references, props, and the node cap.
pub fn ui_dry_render(hub: &Arc<Hub>, ui: &Interface) -> Vec<String> {
    let data = build_ui_data(hub, 3, 1400.0);
    let rows: Vec<Value> = data
        .get("sessions")
        .and_then(sb_uiscript::items)
        .map(|s| s.to_vec())
        .unwrap_or_default();
    let agents = hub.agents();
    let agent_ids: Vec<String> = agents.iter().map(|a| a.meta().id).collect();

    let mut errs = Vec::new();
    let Some(slots) = &ui.slots else { return errs };
    for (slot, root) in slots {
        let Some(root) = root else {
            errs.push(format!("slots.{slot}: the slot is empty"));
            continue;
        };
        if !SESSION_SLOTS.contains_key(slot.as_str()) {
            let mut r = DryRenderer { agent_ids: &agent_ids, nodes: 0 };
            let sc = Scope::new(data.clone(), None);
            if let Err(e) = r.expand(root, &sc) {
                errs.push(format!("slots.{slot}: {e}"));
            }
            continue;
        }
        for row in &rows {
            let mut r = DryRenderer { agent_ids: &agent_ids, nodes: 0 };
            let sc = Scope::new(data.clone(), Some(row.clone()));
            if let Err(e) = r.expand(root, &sc) {
                let title = row.get("title").and_then(Value::as_str).unwrap_or_default();
                errs.push(format!("slots.{slot} for {title}: {e}"));
                break;
            }
        }
    }
    errs
}

struct DryRenderer<'a> {
    agent_ids: &'a [String],
    nodes: usize,
}

impl<'a> DryRenderer<'a> {
    fn add(&mut self, k: usize) -> Result<(), String> {
        self.nodes += k;
        if self.nodes > UI_MAX_NODES {
            return Err(format!("the slot renders more than {UI_MAX_NODES} nodes"));
        }
        Ok(())
    }

    fn expand(&mut self, n: &Node, sc: &Scope) -> Result<usize, String> {
        if n.r#type == "table" {
            self.table(n, sc)?;
            return Ok(1);
        }
        let scopes = sc.expand(n).map_err(|e| format!("{}: {e}", n.r#type))?;
        let mut count = 0;
        for s in scopes {
            self.node(n, &s)?;
            count += 1;
        }
        Ok(count)
    }

    fn node(&mut self, n: &Node, sc: &Scope) -> Result<(), String> {
        if COMPONENTS.contains_key(n.r#type.as_str()) {
            self.component(n, sc).map_err(|e| format!("{}: {e}", n.r#type))?;
            self.add(1)?;
            self.size_props(n, sc).map_err(|e| format!("{}: {e}", n.r#type))?;
            return Ok(());
        }
        if !NATIVE_TYPES.contains_key(n.r#type.as_str()) {
            return Err(format!("unknown node type {}", go_quote(&n.r#type)));
        }
        if !n.kids.is_empty() && !CONTAINERS.contains_key(n.r#type.as_str()) {
            return Err(format!("{} cannot hold kids", n.r#type));
        }
        sc.interp(&n.text).map_err(|e| format!("{} text: {e}", n.r#type))?;
        match n.r#type.as_str() {
            "grid" => {
                self.num(sc, n.props.get("columns")).map_err(|e| format!("grid columns: {e}"))?;
            }
            "progress" => {
                self.num(sc, n.props.get("value")).map_err(|e| format!("progress value: {e}"))?;
            }
            "image" => {
                let src = self.str_val(sc, n.props.get("src")).map_err(|e| format!("image src: {e}"))?;
                if !src.starts_with("data:image/") {
                    return Err("image src must be a data:image/ URI".into());
                }
            }
            _ => {}
        }
        self.add(1)?;
        if n.r#type == "scroll" {
            self.add(1)?;
        }
        self.props(n, sc).map_err(|e| format!("{}: {e}", n.r#type))?;
        for k in &n.kids {
            let Some(k) = k else { return Err("null node".into()) };
            self.expand(k, sc)?;
        }
        if let Some(a) = &n.on_click {
            sc.action(a).map_err(|e| format!("{} onClick: {e}", n.r#type))?;
            match n.r#type.as_str() {
                "button" | "glass" => {}
                "panel" => self.add(1)?,
                _ => self.add(2)?,
            }
        }
        Ok(())
    }

    fn component(&self, n: &Node, sc: &Scope) -> Result<(), String> {
        if matches!(n.r#type.as_str(), "sb.inbox" | "sb.limits" | "sb.goals") {
            return Ok(());
        }
        let id = self.str_val(sc, n.props.get("session"))?;
        if id.is_empty() {
            return Err("no session given".into());
        }
        if !self.agent_ids.iter().any(|x| x == &id) {
            return Err(format!("no session {}", go_quote(&id)));
        }
        Ok(())
    }

    fn table(&mut self, n: &Node, sc: &Scope) -> Result<(), String> {
        let cols_val = n.props.get("columns").cloned().unwrap_or(Value::Null);
        let cols = sb_uiscript::columns(&cols_val).map_err(|e| format!("table: {e}"))?;
        if cols.len() != n.kids.len() {
            return Err(format!("table: {} columns and {} kids", cols.len(), n.kids.len()));
        }
        self.num(sc, n.props.get("gap")).map_err(|e| format!("table gap: {e}"))?;
        self.num(sc, n.props.get("rowHeight")).map_err(|e| format!("table rowHeight: {e}"))?;
        let head = match self.val(sc, n.props.get("header")).map_err(|e| format!("table header: {e}"))? {
            Some(Value::Bool(b)) => b,
            _ => true,
        };
        let align = self.str_val(sc, n.props.get("align")).map_err(|e| format!("table align: {e}"))?;
        self.num(sc, n.props.get("pad")).map_err(|e| format!("table pad: {e}"))?;
        for (i, c) in cols.iter().enumerate() {
            let a = if !c.align.is_empty() {
                c.align.as_str()
            } else if !align.is_empty() {
                align.as_str()
            } else {
                "start"
            };
            if !ALIGNS.contains_key(a) {
                return Err(format!("table column {} align {} is not start, center, end or stretch", i + 1, go_quote(a)));
            }
        }
        self.add(2)?;
        self.props(n, sc).map_err(|e| format!("table: {e}"))?;
        if head {
            for (i, c) in cols.iter().enumerate() {
                sc.interp(&c.title).map_err(|e| format!("table column {} title: {e}", i + 1))?;
            }
            self.add(3 + cols.len())?;
        }
        let rows = sc.expand(n).map_err(|e| format!("table: {e}"))?;
        for rs in rows {
            for k in &n.kids {
                let Some(k) = k else { return Err("null node".into()) };
                self.expand(k, &rs)?;
            }
            if let Some(a) = &n.on_click {
                rs.action(a).map_err(|e| format!("table onClick: {e}"))?;
            }
            self.add(4)?;
        }
        Ok(())
    }

    fn size_props(&self, n: &Node, sc: &Scope) -> Result<(), String> {
        for k in ["width", "height", "fill"] {
            self.num(sc, n.props.get(k)).map_err(|e| format!("{k}: {e}"))?;
        }
        let anchor = self.str_val(sc, n.props.get("anchor")).map_err(|e| format!("anchor: {e}"))?;
        if !anchor.is_empty() && !ANCHORS.contains_key(anchor.as_str()) {
            return Err(format!("anchor {} is not fill, center, top, bottom, left or right", go_quote(&anchor)));
        }
        Ok(())
    }

    fn props(&self, n: &Node, sc: &Scope) -> Result<(), String> {
        self.size_props(n, sc)?;
        for k in ["pad", "gap", "borderWidth", "radius", "fontSize", "weight"] {
            self.num(sc, n.props.get(k)).map_err(|e| format!("{k}: {e}"))?;
        }
        let align = self.str_val(sc, n.props.get("align")).map_err(|e| format!("align: {e}"))?;
        if !align.is_empty() && !ALIGNS.contains_key(align.as_str()) {
            return Err(format!("align {} is not start, center, end or stretch", go_quote(&align)));
        }
        for k in ["bg", "color", "border"] {
            let s = self.str_val(sc, n.props.get(k)).map_err(|e| format!("{k}: {e}"))?;
            if !s.is_empty() && !HEX.is_match(&s) && !TOK_REF.is_match(&s) {
                return Err(format!("{k} {} is not a theme token or #rrggbb", go_quote(&s)));
            }
        }
        self.str_val(sc, n.props.get("tip")).map_err(|e| format!("tip: {e}"))?;
        self.val(sc, n.props.get("mono")).map_err(|e| format!("mono: {e}"))?;
        Ok(())
    }

    fn val(&self, sc: &Scope, v: Option<&Value>) -> Result<Option<Value>, String> {
        let Some(v) = v else { return Ok(None) };
        if v.is_null() {
            return Ok(None);
        }
        sc.value(v).map(Some).map_err(|e| e.to_string())
    }

    fn num(&self, sc: &Scope, v: Option<&Value>) -> Result<Option<f64>, String> {
        let Some(got) = self.val(sc, v)? else { return Ok(None) };
        if got.is_null() {
            return Ok(None);
        }
        sb_uiscript::number(&got).map(Some).ok_or_else(|| format!("{got} is not a number"))
    }

    fn str_val(&self, sc: &Scope, v: Option<&Value>) -> Result<String, String> {
        let Some(got) = self.val(sc, v)? else { return Ok(String::new()) };
        if got.is_null() {
            return Ok(String::new());
        }
        got.as_str().map(str::to_string).ok_or_else(|| format!("{got} is not text"))
    }
}

/// Mutates Hub settings, saves state.json, and notifies views (Go `Hub.UpdateSettings` / `Hub.UseUI`).
pub(crate) fn update_settings(hub: &Arc<Hub>, use_ui: bool, f: impl FnOnce(&mut Settings)) {
    {
        let mut i = hub.mu.lock();
        f(&mut i.settings);
        if use_ui {
            i.ui_skip = false;
            i.ui_starts = 0;
        }
    }
    hub.save();
    hub.each(|v| v.settings_changed());
}

/// Go `mcpServer.uiCall`.
pub fn ui_call(hub: &Arc<Hub>, name: &str, args: &Map<String, Value>) -> Result<String, String> {
    let set = hub.settings();
    let title = args.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
    match name {
        "get_ui" => {
            if !title.is_empty() {
                if title.eq_ignore_ascii_case(DEFAULT_NAME) {
                    return Err(format!("{DEFAULT_NAME} is built into Switchboard and has no JSON"));
                }
                let Some(raw) = set.interfaces.get(&title) else {
                    return Err(format!("no interface called {title}"));
                };
                return Ok(gojson::marshal_value(raw));
            }
            Ok(gojson::marshal_value_indent(&ui_guide(hub, &set)))
        }
        "save_ui" => {
            let raw = ui_arg_json(args.get("interface"))?;
            let ui = sb_uiscript::parse(&raw).map_err(|errs| errs.join("; "))?;
            let title = ui.name.trim().to_string();
            sb_uiscript::check_name(&title, &set.interfaces).map_err(|e| e.to_string())?;
            let errs = ui_dry_render(hub, &ui);
            if !errs.is_empty() {
                return Err(errs.join("; "));
            }
            let val: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
            update_settings(hub, true, |s| {
                s.interfaces.insert(title.clone(), val);
                s.interface = title.clone();
            });
            Ok(format!("Saved {title} and switched to it. A slot that fails to render shows the Go default with a notice."))
        }
        "use_ui" => {
            if title.is_empty() {
                return Err("a name is required".into());
            }
            if title.eq_ignore_ascii_case(DEFAULT_NAME) {
                update_settings(hub, true, |s| s.interface.clear());
                return Ok(format!("Switched to {DEFAULT_NAME}."));
            }
            if !set.interfaces.contains_key(&title) {
                return Err(format!("no interface called {title}"));
            }
            update_settings(hub, true, |s| s.interface = title.clone());
            Ok(format!("Switched to {title}."))
        }
        "delete_ui" => {
            if title.eq_ignore_ascii_case(DEFAULT_NAME) {
                return Err(format!("{DEFAULT_NAME} is built in and cannot be deleted"));
            }
            if !set.interfaces.contains_key(&title) {
                return Err(format!("no interface called {title}"));
            }
            let mut was_on = false;
            update_settings(hub, false, |s| {
                s.interfaces.remove(&title);
                if s.interface == title {
                    s.interface.clear();
                    was_on = true;
                }
            });
            if was_on {
                Ok(format!("Deleted {title} and switched to {DEFAULT_NAME}."))
            } else {
                Ok(format!("Deleted {title}."))
            }
        }
        _ => Err(format!("unknown tool {name}")),
    }
}
