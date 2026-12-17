//! Moving values between Lisp and JSON (Go `toLisp`, `toGo`, `storable`) and the
//! host values scripts can hold (`denial`, `startHandle`).

use std::sync::Arc;

use parking_lot::Mutex;
use sb_core::traits::AgentRef;
use sb_lisp::{str_val, type_name, Map, Native, Value};
use serde_json::{Map as JsonMap, Number, Value as Json};

pub fn kw(s: &str) -> Value {
    Value::kw(s)
}

/// Go `scriptName`: a keyword's name as a string, anything else as it is.
pub fn script_name(v: &Value) -> Value {
    match v {
        Value::Keyword(k) => Value::str(k.as_str()),
        _ => v.clone(),
    }
}

/// Go `lisp.Str(scriptName(v))`.
pub fn name_str(v: &Value) -> String {
    str_val(&script_name(v))
}

/// Go `mapStr`: a string field of a map, "" otherwise.
pub fn map_str(m: &Map, k: &str) -> String {
    match m.get_kw(k) {
        Some(Value::Str(s)) => s.to_string(),
        _ => String::new(),
    }
}

/// Go `lisp.MapOf(k1, v1, …)` with keyword keys, in order.
pub fn map_of(kv: Vec<(&str, Value)>) -> Map {
    let mut m = Map::new();
    for (k, v) in kv {
        m.insert(kw(k), v);
    }
    m
}

/// Go `toLisp` for JSON data (ui data, tool inputs, event extras).
pub fn to_lisp(v: &Json) -> Value {
    match v {
        Json::Null => Value::Nil,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Int(i)
            } else if let Some(u) = n.as_u64() {
                Value::Int(u as i64)
            } else {
                Value::Float(n.as_f64().unwrap_or(0.0))
            }
        }
        Json::String(s) => Value::str(s.as_str()),
        Json::Array(a) => Value::vector(a.iter().map(to_lisp).collect()),
        Json::Object(o) => Value::map(json_map_to_lisp(o)),
    }
}

/// A JSON object as a Lisp map with keyword keys, sorted like Go.
pub fn json_map_to_lisp(o: &JsonMap<String, Json>) -> Map {
    let mut keys: Vec<&String> = o.keys().collect();
    keys.sort();
    let mut m = Map::new();
    for k in keys {
        m.insert(kw(k), to_lisp(&o[k]));
    }
    m
}

/// Event extras from `sb_core::traits::ScriptHost::event`: like [`to_lisp`], but
/// `{"kw": "name"}` is the keyword `:name` (Go passes `lisp.Keyword` values).
pub fn event_value(v: &Json) -> Value {
    match v {
        Json::Object(o) if o.len() == 1 => match o.get("kw") {
            Some(Json::String(s)) => kw(s),
            _ => to_lisp(v),
        },
        Json::Array(a) => Value::vector(a.iter().map(event_value).collect()),
        _ => to_lisp(v),
    }
}

/// Go `toLisp([]string)`.
pub fn strings_to_lisp(list: &[String]) -> Value {
    Value::vector(list.iter().map(|s| Value::str(s.as_str())).collect())
}

/// Go `toGo`: a Lisp value as JSON. Whole numbers become JSON numbers (Go float64).
pub fn to_go(v: &Value) -> Result<Json, String> {
    match v {
        Value::Nil => Ok(Json::Null),
        Value::Bool(b) => Ok(Json::Bool(*b)),
        Value::Str(s) => Ok(Json::String(s.to_string())),
        Value::Int(i) => Ok(Number::from_f64(*i as f64).map(Json::Number).unwrap_or(Json::Null)),
        Value::Float(f) => {
            if f.is_nan() || f.is_infinite() {
                return Err(format!("{} is not a number JSON can hold", go_float(*f)));
            }
            Ok(Number::from_f64(*f).map(Json::Number).unwrap_or(Json::Null))
        }
        Value::Keyword(k) => Ok(Json::String(k.as_str().to_string())),
        Value::Vector(_) | Value::List(_) | Value::Set(_) => {
            let items = sb_lisp::seq_items(v).unwrap_or_default();
            let mut out = Vec::with_capacity(items.len());
            for it in items.iter() {
                out.push(to_go(it)?);
            }
            Ok(Json::Array(out))
        }
        Value::Map(m) => {
            let mut out = JsonMap::new();
            for (k, val) in m.iter() {
                let g = to_go(val)?;
                out.insert(name_str(k), g);
            }
            Ok(Json::Object(out))
        }
        _ => Err(format!("a {} cannot become JSON", type_name(v))),
    }
}

fn go_float(f: f64) -> String {
    if f.is_nan() {
        "NaN".to_string()
    } else if f > 0.0 {
        "+Inf".to_string()
    } else {
        "-Inf".to_string()
    }
}

/// Go `storable`: only data can be kept across restarts.
pub fn storable(v: &Value) -> Result<(), String> {
    match v {
        Value::Nil | Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::Str(_) | Value::Keyword(_) => Ok(()),
        Value::Vector(_) | Value::List(_) | Value::Set(_) => {
            for it in sb_lisp::seq_items(v).unwrap_or_default().iter() {
                storable(it)?;
            }
            Ok(())
        }
        Value::Map(m) => {
            for (k, val) in m.iter() {
                storable(k)?;
                storable(val)?;
            }
            Ok(())
        }
        _ => Err(format!(
            "a {} cannot be stored; store numbers, strings, keywords and collections of them",
            type_name(v)
        )),
    }
}

/// Go `*denial`: what `sb/deny` returns.
#[derive(Debug)]
pub struct Denial {
    pub why: String,
}

impl Native for Denial {
    fn type_name(&self) -> String {
        "*main.denial".to_string()
    }
    fn display(&self) -> Option<String> {
        Some(format!("#<deny {}>", self.why))
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

pub fn denial(why: &str) -> Value {
    Value::native(Denial { why: why.to_string() })
}

/// The reason, when `v` is a denial.
pub fn as_denial(v: &Value) -> Option<String> {
    v.as_native::<Denial>().map(|d| d.why.clone())
}

/// Go `*startHandle`: what `sb/start!` returns, for `sb/await`.
pub struct StartHandle {
    pub origin: String,
    /// Closed (dropped) when the start finished, with or without an error.
    pub(crate) done: crossbeam_channel::Receiver<()>,
    pub(crate) turn: crossbeam_channel::Receiver<()>,
    pub(crate) turn_tx: crossbeam_channel::Sender<()>,
    pub(crate) agent: Mutex<Option<AgentRef>>,
    pub(crate) err: Mutex<Option<String>>,
}

impl Native for StartHandle {
    fn type_name(&self) -> String {
        "*main.startHandle".to_string()
    }
    fn display(&self) -> Option<String> {
        Some(format!("#<start {}>", self.origin))
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

pub fn native_start(h: Arc<StartHandle>) -> Value {
    Value::Native(h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_round_trips_through_lisp() {
        let v = json!({"b": [1, 2.5, "x"], "a": {"n": null, "t": true}});
        let l = to_lisp(&v);
        assert_eq!(sb_lisp::pr(&l), r#"{:a {:n nil, :t true}, :b [1 2.5 "x"]}"#);
        let back = to_go(&l).unwrap();
        assert_eq!(back, json!({"a": {"n": null, "t": true}, "b": [1.0, 2.5, "x"]}));
    }

    #[test]
    fn keywords_become_strings_in_json() {
        let m = map_of(vec![("action", kw("run-command")), ("n", Value::Int(3))]);
        assert_eq!(to_go(&Value::map(m)).unwrap(), json!({"action": "run-command", "n": 3.0}));
        assert!(to_go(&Value::Float(f64::NAN)).unwrap_err().contains("not a number JSON can hold"));
        assert!(to_go(&Value::atom(Value::Nil)).unwrap_err().contains("a atom cannot become JSON"));
    }

    #[test]
    fn event_values_carry_keywords() {
        let v = event_value(&json!({"kw": "done"}));
        assert_eq!(sb_lisp::pr(&v), ":done");
        let v = event_value(&json!("text"));
        assert_eq!(sb_lisp::pr(&v), "\"text\"");
    }

    #[test]
    fn only_data_is_storable() {
        let ok = to_lisp(&json!({"a": [1, "x", {"b": false}]}));
        assert!(storable(&ok).is_ok());
        let bad = Value::vector(vec![Value::atom(Value::Nil)]);
        assert!(storable(&bad).unwrap_err().contains("cannot be stored"));
        assert!(storable(&denial("no")).is_err());
    }

    #[test]
    fn denials_print_and_unwrap() {
        let d = denial("not there");
        assert_eq!(as_denial(&d).as_deref(), Some("not there"));
        assert_eq!(sb_lisp::type_name(&d), "*main.denial");
        assert!(as_denial(&Value::Nil).is_none());
    }
}
