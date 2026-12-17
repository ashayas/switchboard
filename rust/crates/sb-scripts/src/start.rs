//! The `:start-session` filter: the request (Go `startReq`), what a filter may
//! change (`filterResult`) and how bar starts keep the user's fields (`mergeUnset`).

use sb_lisp::{equal, pr, type_name, Map, Value};

use crate::convert::{as_denial, kw, map_of};
use crate::defs::START_WRITABLE;

/// Go `startReq`: a session about to start.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartReq {
    pub title: String,
    pub folder: String,
    pub host: String,
    pub account: String,
    pub goal: String,
    pub operator: String,
    pub agent: String,
    pub prompt: String,
    pub mode: String,
    /// `dispatcher`, `user` or `script:<file>`.
    pub by: String,
}

impl StartReq {
    /// Go `toMap`.
    pub fn to_map(&self) -> Map {
        let s = |x: &String| Value::str(x.as_str());
        map_of(vec![
            ("title", s(&self.title)),
            ("folder", s(&self.folder)),
            ("host", s(&self.host)),
            ("account", s(&self.account)),
            ("goal", s(&self.goal)),
            ("operator", s(&self.operator)),
            ("agent", s(&self.agent)),
            ("prompt", s(&self.prompt)),
            ("mode", s(&self.mode)),
            ("by", kw(&self.by)),
        ])
    }

    /// Go `field`: the writable fields by name.
    pub fn field(&self, k: &str) -> Option<&String> {
        match k {
            "title" => Some(&self.title),
            "host" => Some(&self.host),
            "account" => Some(&self.account),
            "goal" => Some(&self.goal),
            "operator" => Some(&self.operator),
            _ => None,
        }
    }

    pub fn field_mut(&mut self, k: &str) -> Option<&mut String> {
        match k {
            "title" => Some(&mut self.title),
            "host" => Some(&mut self.host),
            "account" => Some(&mut self.account),
            "goal" => Some(&mut self.goal),
            "operator" => Some(&mut self.operator),
            _ => None,
        }
    }
}

/// Go `filterResult`: apply what a `:start-session` filter returned to the request.
/// Returns the request, a refusal ("" for none), or an error.
pub fn filter_result(input: &StartReq, v: &Value, where_: &str) -> Result<(StartReq, String), String> {
    if v.is_nil() {
        return Ok((input.clone(), String::new()));
    }
    if let Some(why) = as_denial(v) {
        return Ok((input.clone(), why));
    }
    let Some(x) = v.as_map() else {
        return Err(format!(
            "the :start-session filter at {where_} returned a {}; return the request, nil, or (sb/deny \"why\")",
            type_name(v)
        ));
    };
    let mut out = input.clone();
    let orig = input.to_map();
    for k in x.keys() {
        let nv = x.get(k).cloned().unwrap_or_default();
        let ov = orig.get(k);
        let (Value::Keyword(name), Some(ov)) = (k, ov) else {
            return Err(format!("the :start-session filter at {where_} returned the unknown key {}", pr(k)));
        };
        let name = name.as_str().to_string();
        let Some(p) = out.field_mut(&name) else {
            if !equal(&nv, ov) {
                return Err(format!(
                    "the :start-session filter at {where_} changed :{name}; it can change only :operator, :host, :account, :goal and :title"
                ));
            }
            continue;
        };
        match &nv {
            Value::Nil => p.clear(),
            Value::Str(s) => *p = s.trim().to_string(),
            _ => {
                return Err(format!(
                    "the :start-session filter at {where_} set :{name} to a {}; it must be a string or nil",
                    type_name(&nv)
                ))
            }
        }
    }
    Ok((out, String::new()))
}

/// Go `mergeUnset`: fill only the fields the bar left empty; never the host.
pub fn merge_unset(bar: &StartReq, out: &StartReq) -> StartReq {
    let mut merged = bar.clone();
    for k in START_WRITABLE {
        if k == "host" {
            continue;
        }
        let fill = out.field(k).cloned().unwrap_or_default();
        if let Some(p) = merged.field_mut(k) {
            if p.is_empty() {
                *p = fill;
            }
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::denial;

    /// Go `TestFilterMerge`.
    #[test]
    fn filter_merge() {
        let bar = StartReq {
            title: "Find the Question".into(),
            folder: "/heart-of-gold".into(),
            host: "box".into(),
            account: "Ford Prefect".into(),
            goal: "".into(),
            by: "user".into(),
            ..Default::default()
        };
        let out = StartReq {
            title: "Review: Find the Question".into(),
            folder: "/heart-of-gold".into(),
            host: "other".into(),
            account: "Zaphod Beeblebrox".into(),
            goal: "42".into(),
            operator: "Marvin".into(),
            ..Default::default()
        };
        let got = merge_unset(&bar, &out);
        assert!(
            got.host == "box"
                && got.account == "Ford Prefect"
                && got.goal == "42"
                && got.operator == "Marvin"
                && got.title == "Find the Question",
            "{got:?}"
        );

        let r = "init.clj:1";
        let input = StartReq { title: "t".into(), folder: "/heart-of-gold".into(), by: "dispatcher".into(), ..Default::default() };
        let changed = input.to_map().assoc(kw("operator"), "Ops").assoc(kw("goal"), Value::Nil);
        match filter_result(&input, &Value::map(changed), r) {
            Ok((out, deny)) if deny.is_empty() && out.operator == "Ops" && out.folder == "/heart-of-gold" => {}
            other => panic!("{other:?}"),
        }
        match filter_result(&input, &Value::map(input.to_map().assoc(kw("folder"), "/etc")), r) {
            Err(e) if e.contains("changed :folder") => {}
            other => panic!("folder change: {other:?}"),
        }
        if filter_result(&input, &Value::map(input.to_map().assoc(kw("mode"), "bypassPermissions")), r).is_ok() {
            panic!("a filter raised the mode");
        }
        match filter_result(&input, &denial("no"), r) {
            Ok((_, deny)) if deny == "no" => {}
            other => panic!("deny {other:?}"),
        }
        if filter_result(&input, &Value::Int(3), r).is_ok() {
            panic!("a number passed as a request");
        }
    }

    #[test]
    fn filter_result_rejects_unknown_and_non_string_keys() {
        let input = StartReq { title: "t".into(), ..Default::default() };
        let e = filter_result(&input, &Value::map(input.to_map().assoc(kw("planet"), "x")), "f:1").unwrap_err();
        assert!(e.contains("returned the unknown key :planet"), "{e}");
        let e = filter_result(&input, &Value::map(input.to_map().assoc("title", "x")), "f:1").unwrap_err();
        assert!(e.contains("unknown key \"title\""), "{e}");
        let e = filter_result(&input, &Value::map(input.to_map().assoc(kw("goal"), Value::Int(4))), "f:1").unwrap_err();
        assert!(e.contains("set :goal to a number"), "{e}");
        let (out, _) = filter_result(&input, &Value::map(input.to_map().assoc(kw("title"), "  spaced  ")), "f:1").unwrap();
        assert_eq!(out.title, "spaced");
    }

    #[test]
    fn to_map_has_every_field() {
        let m = StartReq { by: "dispatcher".into(), ..Default::default() }.to_map();
        assert_eq!(m.len(), 10);
        assert_eq!(pr(m.get_kw("by").unwrap()), ":dispatcher");
    }
}
