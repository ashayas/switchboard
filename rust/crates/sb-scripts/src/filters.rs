//! The general filters (Go `filterMerge`): apply what an `sb/before` filter
//! returned, within what that filter may change.

use sb_lisp::{equal, pr, type_name, Map, Value};

use crate::convert::{as_denial, kw};
use crate::defs::FILTER_SPECS;

/// Go `filterMerge`: `(changed map, refusal)` or an error naming the filter and `where_`.
pub fn filter_merge(name: &str, cur: &Map, v: &Value, where_: &str) -> Result<(Map, String), String> {
    let spec = FILTER_SPECS.get(name).cloned().unwrap_or(crate::defs::FilterSpec { writable: &[], deny: false });
    if v.is_nil() {
        return Ok((cur.clone(), String::new()));
    }
    if let Some(why) = as_denial(v) {
        if !spec.deny {
            return Err(format!("the :{name} filter at {where_} cannot deny; return nil or a changed map"));
        }
        return Ok((cur.clone(), why));
    }
    if let Value::Str(s) = v {
        if spec.writable.len() != 1 {
            return Err(format!("the :{name} filter at {where_} returned a string; return a map"));
        }
        return Ok((cur.assoc(kw(spec.writable[0]), Value::Str(s.clone())), String::new()));
    }
    let Some(x) = v.as_map() else {
        return Err(format!("the :{name} filter at {where_} returned a {}", type_name(v)));
    };
    let mut out = cur.clone();
    for k in x.keys() {
        let key = match k {
            Value::Keyword(n) => n.as_str().to_string(),
            _ => String::new(),
        };
        let nv = x.get(k).cloned().unwrap_or_default();
        let Some(ov) = cur.get(k) else {
            return Err(format!("the :{name} filter at {where_} returned the unknown key {}", pr(k)));
        };
        if !spec.writable.contains(&key.as_str()) {
            if !equal(&nv, ov) {
                return Err(format!("the :{name} filter at {where_} changed :{key}, which it cannot change"));
            }
            continue;
        }
        if !matches!(nv, Value::Str(_)) {
            return Err(format!(
                "the :{name} filter at {where_} set :{key} to a {}; it must be a string",
                type_name(&nv)
            ));
        }
        out = out.assoc(k.clone(), nv);
    }
    Ok((out, String::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::{denial, map_of, map_str};

    /// Go `TestFilterSpecs`.
    #[test]
    fn filter_specs() {
        let r = ":0";
        let input = map_of(vec![("session", Value::Nil), ("text", Value::str("line"))]);
        match filter_merge("report", &input, &Value::str("short"), r) {
            Ok((out, _)) if map_str(&out, "text") == "short" => {}
            other => panic!("{:?}", other.map(|(m, d)| (pr(&Value::map(m)), d))),
        }
        match filter_merge("report", &input, &denial("x"), r) {
            Ok((_, deny)) if deny == "x" => {}
            _ => panic!("report deny"),
        }
        if filter_merge("send-message", &input, &denial("x"), r).is_ok() {
            panic!("send-message denied");
        }
        if filter_merge("report", &input, &Value::map(input.assoc(kw("session"), "s2")), r).is_ok() {
            panic!("report changed :session");
        }
        let n = map_of(vec![("title", Value::str("t")), ("body", Value::str("b")), ("event", kw("done"))]);
        match filter_merge("notify", &n, &Value::map(n.assoc(kw("body"), "B")), r) {
            Ok((out, _)) if map_str(&out, "body") == "B" => {}
            other => panic!("{:?}", other.map(|(m, d)| (pr(&Value::map(m)), d))),
        }
    }

    #[test]
    fn filter_merge_errors() {
        let n = map_of(vec![("title", Value::str("t")), ("body", Value::str("b"))]);
        let e = filter_merge("notify", &n, &Value::str("x"), "a:1").err().expect("an error");
        assert!(e.contains("returned a string; return a map"), "{e}");
        let e = filter_merge("notify", &n, &Value::map(n.assoc(kw("extra"), "x")), "a:1").err().expect("an error");
        assert!(e.contains("unknown key :extra"), "{e}");
        let e = filter_merge("notify", &n, &Value::map(n.assoc(kw("title"), Value::Int(1))), "a:1").err().expect("an error");
        assert!(e.contains("set :title to a number; it must be a string"), "{e}");
        let e = filter_merge("notify", &n, &Value::Int(1), "a:1").err().expect("an error");
        assert_eq!(e, "the :notify filter at a:1 returned a number");
        let (out, deny) = filter_merge("pick-sprite", &n, &Value::Nil, "a:1").unwrap();
        assert!(deny.is_empty() && map_str(&out, "title") == "t");
    }
}
