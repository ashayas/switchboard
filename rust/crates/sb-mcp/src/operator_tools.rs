//! operator_tools.go: create/update/list_operators, minus the Hub calls.
//!

use crate::defs::{host_label, OPERATOR_ICON_NAMES};
use crate::gojson;
use crate::memory::operator_store;
use crate::server::CallCtx;
use crate::text::{eq_fold, go_quote};
use crate::ui_tools::update_settings;
use regex::Regex;
use sb_core::agent::new_id;
use sb_core::hub::Hub;
use sb_core::operator::{agency_mode, agency_or_worker, check_operator_fields};
use sb_core::start_guard::mode_rank;
use sb_core::time::GoTime;
use sb_core::types::{Operator, Settings, State};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, OnceLock};

/// Go `Operator.agency()`.
pub fn agency_of(o: &Operator) -> &str {
    agency_or_worker(&o.agency)
}

fn hex_color() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^#([0-9a-fA-F]{6}|[0-9a-fA-F]{8})$").unwrap())
}

/// Go `setOperator`: applies the tool's arguments.
pub fn set_operator_fields(o: &mut Operator, args: &Map<String, Value>) -> Result<(), String> {
    for (k, dst) in [
        ("name", &mut o.name),
        ("specialty", &mut o.specialty),
        ("personality", &mut o.personality),
        ("biases", &mut o.biases),
        ("agency", &mut o.agency),
        ("agent", &mut o.provider),
        ("model", &mut o.model),
        ("effort", &mut o.effort),
        ("account", &mut o.account),
        ("host", &mut o.host),
        ("color", &mut o.color),
        ("icon", &mut o.icon),
    ] {
        if let Some(Value::String(v)) = args.get(k) {
            *dst = v.trim().to_string();
        }
    }
    if let Some(Value::Bool(v)) = args.get("auto_pick") {
        o.auto_pick = *v;
    }
    o.agency = o.agency.to_lowercase();
    o.icon = o.icon.to_lowercase();
    o.provider = o.provider.to_lowercase();
    if o.provider == "claude" {
        o.provider.clear();
    }
    let given = |k: &str| args.get(k).is_some_and(|v| !v.is_null());
    if !o.provider.is_empty() && o.provider != "codex" && o.provider != "gemini" {
        return Err(format!("unknown agent {}; use claude, codex or gemini", go_quote(&o.provider)));
    }
    if given("color") && !o.color.is_empty() && !hex_color().is_match(&o.color) {
        return Err(format!("color {} is not #rrggbb", go_quote(&o.color)));
    }
    if given("icon") && !o.icon.is_empty() && !OPERATOR_ICON_NAMES.contains(&o.icon.as_str()) {
        return Err(format!("no icon named {}; use one of {}", go_quote(&o.icon), OPERATOR_ICON_NAMES.join(", ")));
    }
    Ok(())
}

/// Go `approveAgency`'s test: what to ask the user before saving `o`, or
/// `None` when its agency does not start sessions above the user's default
/// mode (or did not change). `was` is the old agency's mode, `default_mode`
/// the user's `Settings.Mode`.
pub fn agency_needs_approval(o: &Operator, was: &str, default_mode: &str) -> Option<String> {
    let mode = agency_mode(agency_of(o));
    let def = if default_mode.is_empty() { "default" } else { default_mode };
    if mode == was || mode_rank(mode) <= mode_rank(def) {
        return None;
    }
    Some(format!("make {} {}, so its runs start in {mode}, above your default mode, {def}", o.name, agency_of(o)))
}

/// The refusal when the user declines an agency.
pub fn agency_declined(summary: &str) -> String {
    format!("the user declined to {summary}; do not try again unless the user asks")
}

/// Go `operatorRow`.
#[derive(Clone, Debug, Serialize)]
pub struct OperatorRow {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub specialty: String,
    pub agency: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub defaults: BTreeMap<String, String>,
    pub auto_pick: bool,
    #[serde(rename = "running_sessions")]
    pub running: usize,
    pub memory_bytes: usize,
}

/// One row of list_operators. `running` counts its sessions that have not
/// ended; `memory_bytes` is its memory store's size.
pub fn operator_row(o: &Operator, running: usize, memory_bytes: usize) -> OperatorRow {
    let mut defaults = BTreeMap::new();
    for (k, v) in [("agent", &o.provider), ("model", &o.model), ("effort", &o.effort), ("account", &o.account), ("host", &o.host)] {
        if !v.is_empty() {
            defaults.insert(k.to_string(), v.clone());
        }
    }
    OperatorRow {
        name: o.name.clone(),
        specialty: o.specialty.clone(),
        agency: agency_of(o).to_string(),
        defaults,
        auto_pick: o.auto_pick,
        running,
        memory_bytes,
    }
}

/// list_operators' text.
pub fn list_operators(rows: &[OperatorRow]) -> String {
    if rows.is_empty() {
        return "There are no operators. The user can add them in Settings > Operators, or ask you to.".into();
    }
    gojson::marshal(rows)
}

/// Go `Settings.operator(id)`.
pub fn operator_by_id<'a>(set: &'a Settings, id: &str) -> Option<&'a Operator> {
    if id.is_empty() {
        return None;
    }
    set.operators.iter().find(|o| o.id == id)
}

/// Go `Settings.operatorNamed(ref)`.
pub fn operator_named<'a>(set: &'a Settings, r: &str) -> Option<&'a Operator> {
    let r = r.trim().strip_prefix('@').unwrap_or(r.trim());
    if r.is_empty() {
        return None;
    }
    set.operators.iter().find(|o| o.id == r || eq_fold(&o.name, r))
}

/// Go `Hub.SaveOperator`.
pub fn save_operator(hub: &Arc<Hub>, mut o: Operator) -> Result<Operator, String> {
    o.name = o.name.trim().to_string();
    let mut err: Option<String> = None;
    let mut saved = Operator::default();
    update_settings(hub, false, |s| {
        let others: Vec<(&str, &str)> = s.operators.iter().map(|x| (x.id.as_str(), x.name.as_str())).collect();
        if let Err(e) = check_operator_fields(others, &o.id, &o.name, &o.agency) {
            err = Some(e.to_string());
            return;
        }
        if !o.id.is_empty() {
            if let Some(slot) = s.operators.iter_mut().find(|x| x.id == o.id) {
                o.created = slot.created;
                *slot = o.clone();
                saved = o.clone();
                return;
            }
        }
        o.id = new_id();
        o.created = GoTime::now();
        s.operators.push(o.clone());
        saved = o.clone();
    });
    if let Some(e) = err {
        return Err(e);
    }
    Ok(saved)
}

/// Go `mcpServer.approveAgency`.
pub fn approve_agency(hub: &Arc<Hub>, ctx: &CallCtx, tool: &str, o: &Operator, was: &str) -> Result<(), String> {
    let def = hub.settings().mode;
    let Some(summary) = agency_needs_approval(o, was, &def) else {
        return Ok(());
    };
    let mut input = Map::new();
    input.insert("operator".into(), json!(o.name));
    input.insert("agency".into(), json!(agency_of(o)));
    let ok = hub.dispatcher.ask_user(ctx.cancel.as_deref(), tool, &summary, input)?;
    if !ok {
        return Err(agency_declined(&summary));
    }
    Ok(())
}

/// Go `mcpServer.listOperators`.
pub fn hub_list_operators(hub: &Arc<Hub>) -> String {
    let ops = hub.settings().operators;
    if ops.is_empty() {
        return list_operators(&[]);
    }
    let mut running: HashMap<String, usize> = HashMap::new();
    for a in hub.agents() {
        let s = a.snapshot();
        if !s.meta.operator.is_empty() && s.state != State::Ended {
            *running.entry(s.meta.operator).or_default() += 1;
        }
    }
    let rows: Vec<OperatorRow> = ops
        .iter()
        .map(|o| {
            let size = operator_store(&o.id).size().unwrap_or(0);
            operator_row(o, *running.get(&o.id).unwrap_or(&0), size)
        })
        .collect();
    list_operators(&rows)
}

/// Go `mcpServer.operatorCall`.
pub fn operator_call(hub: &Arc<Hub>, ctx: &CallCtx, name: &str, args: &Map<String, Value>) -> Result<String, String> {
    match name {
        "list_operators" => Ok(hub_list_operators(hub)),
        "create_operator" => {
            let mut o = Operator { auto_pick: true, ..Default::default() };
            set_operator_fields(&mut o, args)?;
            approve_agency(hub, ctx, name, &o, "")?;
            let o = save_operator(hub, o)?;
            Ok(format!("Created {}.", o.name))
        }
        "update_operator" => {
            let r = args.get("operator").and_then(Value::as_str).unwrap_or("");
            let set = hub.settings();
            let Some(mut o) = operator_named(&set, r).cloned() else {
                return Err(format!("no operator named {}; list_operators shows them", go_quote(r)));
            };
            let was = agency_mode(agency_of(&o));
            set_operator_fields(&mut o, args)?;
            approve_agency(hub, ctx, name, &o, was)?;
            let o = save_operator(hub, o)?;
            Ok(format!("Updated {}.", o.name))
        }
        _ => Err(format!("unknown tool {name}")),
    }
}

/// Go `mcpServer.applyOperator` (operator.go).
pub fn apply_operator(hub: &Arc<Hub>, args: &mut Map<String, Value>) -> Result<Operator, String> {
    let r = args.get("operator").and_then(Value::as_str).unwrap_or("").to_string();
    if r.trim().is_empty() {
        return Ok(Operator::default());
    }
    let set = hub.settings();
    let Some(o) = operator_named(&set, &r).cloned() else {
        return Err(format!("no operator named {}", go_quote(&r)));
    };
    let given = |a: &Map<String, Value>, k: &str| {
        a.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string()
    };
    let fill = |a: &mut Map<String, Value>, k: &str, v: &str| {
        if given(a, k).is_empty() && !v.is_empty() {
            a.insert(k.to_string(), Value::String(v.to_string()));
        }
    };
    let agent = given(args, "agent").to_lowercase();
    let eff_agent = if agent.is_empty() { "claude" } else { agent.as_str() };
    let op_prov = if o.provider.is_empty() { "claude" } else { o.provider.as_str() };
    if agent.is_empty() || eff_agent == op_prov {
        fill(args, "agent", &o.provider);
        fill(args, "model", &o.model);
        fill(args, "effort", &o.effort);
    }
    let on = given(args, "host");
    if on.is_empty() || (on == host_label("") && o.host.is_empty()) || on == o.host {
        fill(args, "host", &o.host);
        fill(args, "account", &o.account);
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn args(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn operator_icon() {
        let mut o = Operator::default();
        set_operator_fields(&mut o, &args(json!({"icon": " Rocket "}))).unwrap();
        assert_eq!(o.icon, "rocket");
        assert!(set_operator_fields(&mut o, &args(json!({"icon": "dragon"}))).is_err(), "dragon accepted");
    }

    #[test]
    fn fields_are_checked_and_normalized() {
        let mut o = Operator { auto_pick: true, ..Default::default() };
        set_operator_fields(&mut o, &args(json!({"name": " Zaphod ", "agent": "Claude", "agency": "ADVISOR", "auto_pick": false}))).unwrap();
        assert_eq!((o.name.as_str(), o.provider.as_str(), o.agency.as_str(), o.auto_pick), ("Zaphod", "", "advisor", false));
        assert_eq!(set_operator_fields(&mut o, &args(json!({"agent": "gpt"}))).unwrap_err(), "unknown agent \"gpt\"; use claude, codex or gemini");
        let mut o = Operator::default();
        assert_eq!(set_operator_fields(&mut o, &args(json!({"color": "red"}))).unwrap_err(), "color \"red\" is not #rrggbb");
    }

    #[test]
    fn raising_agency_above_the_default_asks_the_user() {
        let mut o = Operator { name: "Zaphod".into(), agency: "autonomous".into(), ..Default::default() };
        assert_eq!(
            agency_needs_approval(&o, "", "").as_deref(),
            Some("make Zaphod autonomous, so its runs start in acceptEdits, above your default mode, default")
        );
        assert_eq!(agency_needs_approval(&o, "acceptEdits", ""), None, "unchanged");
        assert_eq!(agency_needs_approval(&o, "", "auto"), None, "below the default");
        o.agency = "advisor".into();
        assert_eq!(agency_needs_approval(&o, "", ""), None);
    }

    #[test]
    fn rows_read_like_go() {
        let o = Operator { name: "Zaphod".into(), model: "opus".into(), auto_pick: true, ..Default::default() };
        assert_eq!(
            list_operators(&[operator_row(&o, 2, 10)]),
            r#"[{"name":"Zaphod","agency":"worker","defaults":{"model":"opus"},"auto_pick":true,"running_sessions":2,"memory_bytes":10}]"#
        );
        assert_eq!(list_operators(&[]), "There are no operators. The user can add them in Settings > Operators, or ask you to.");
    }
}
