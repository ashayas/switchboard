//! Script slots (Go scripts_slots.go): `sb/defslot` draws part of the window.

use std::collections::HashMap;
use std::sync::Arc;

use sb_uiscript::Node;
use serde_json::{Map as JsonMap, Value as Json};

use crate::convert::to_lisp;
use crate::defs::{BUDGET_SLOT, SCRIPT_SLOT_TYPE, SLOT_WAIT, UI_SLOT_NAMES};
use crate::env::ScriptEnv;
use crate::hiccup::hiccup;
use crate::host::{ScriptCall, ScriptHost};
use crate::util::go_duration;

/// Go `slotOut`.
#[derive(Clone, Debug, Default)]
pub struct SlotOut {
    pub node: Option<Node>,
    pub err: Option<String>,
}

impl SlotOut {
    fn err(e: String) -> SlotOut {
        SlotOut { node: None, err: Some(e) }
    }
}

/// The placeholder node a view mounts where a script draws (Go `overlayScriptSlots`).
pub fn script_slot_node(slot: &str) -> Node {
    Node { r#type: SCRIPT_SLOT_TYPE.to_string(), text: slot.to_string(), ..Default::default() }
}

/// Go `overlayScriptSlots`: mark every scripted slot in an interface's slot map.
pub fn overlay_script_slots(slots: &mut std::collections::BTreeMap<String, Option<Node>>, names: &[String]) -> bool {
    if names.is_empty() {
        return false;
    }
    for s in names {
        slots.insert(s.clone(), Some(script_slot_node(s)));
    }
    true
}

impl ScriptHost {
    /// Go `slotNames`: the slots scripts draw, sorted.
    pub fn slot_names(&self) -> Vec<String> {
        let mut out: Vec<String> = self.menu().into_iter().filter(|it| it.kind == "slot").map(|it| it.name).collect();
        out.sort();
        out
    }

    /// Go `slotNode`: draw a slot now, or the last good drawing when the script is slow.
    pub fn slot_node(&self, slot: &str, data: JsonMap<String, Json>, session: Option<Json>) -> Result<Node, String> {
        let mut key = slot.to_string();
        if let Some(Json::Object(row)) = &session {
            let id = match row.get("id") {
                Some(Json::String(s)) => s.clone(),
                Some(v) => v.to_string(),
                None => "<nil>".to_string(),
            };
            key = format!("{key}|{id}");
        }
        let sh = self.clone();
        let name = slot.to_string();
        let res = self.wait_in(SLOT_WAIT, move || {
            let env = sh.env();
            sh.render_slot(env.as_ref(), &name, &data, session.as_ref(), false)
        });
        let mut mu = self.inner.mu.lock();
        let Some(res) = res else {
            if let Some(n) = mu.slot_cache.as_ref().and_then(|c| c.get(&key)) {
                return Ok(n.clone());
            }
            return Err(format!("the script for this slot did not answer within {}", go_duration(SLOT_WAIT)));
        };
        if let Some(n) = &res.node {
            mu.slot_cache.get_or_insert_with(HashMap::new).insert(key, n.clone());
        }
        match (res.node, res.err) {
            (_, Some(e)) => Err(e),
            (Some(n), None) => Ok(n),
            (None, None) => Err("the slot drew nothing".to_string()),
        }
    }

    /// Go `renderSlot`: run a slot's function and check what it drew.
    pub(crate) fn render_slot(
        &self,
        env: Option<&Arc<ScriptEnv>>,
        slot: &str,
        data: &JsonMap<String, Json>,
        session: Option<&Json>,
        dry: bool,
    ) -> SlotOut {
        let Some((env, r)) = env.and_then(|e| e.find("slot", slot).map(|r| (e, r))) else {
            return SlotOut::err(format!("no script draws the {}", UI_SLOT_NAMES.get(slot).copied().unwrap_or("")));
        };
        let mut args = vec![to_lisp(&Json::Object(data.clone()))];
        if sb_uiscript::SESSION_SLOTS.get(slot).copied().unwrap_or(false) {
            args.push(session.map(to_lisp).unwrap_or_default());
        }
        let res = self.invoke(env, &r, BUDGET_SLOT, ScriptCall { dry, ..Default::default() }, args);
        if !dry {
            self.hook_failed(&r, res.as_ref().err().map(String::as_str));
        }
        let v = match res {
            Ok(v) => v,
            Err(e) => return SlotOut::err(e),
        };
        let g = match hiccup(&v) {
            Ok(g) => g,
            Err(e) => return SlotOut::err(format!("slot :{slot} at {}: {e}", r.where_())),
        };
        let raw = match serde_json::to_vec(&Json::Object(g)) {
            Ok(b) => b,
            Err(e) => return SlotOut::err(e.to_string()),
        };
        match sb_uiscript::parse_node(slot, raw) {
            Ok(n) => SlotOut { node: Some(n), err: None },
            Err(errs) => SlotOut::err(format!("slot :{slot} at {}: {}", r.where_(), errs.join("; "))),
        }
    }
}
