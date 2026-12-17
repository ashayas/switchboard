//! Hiccup to interface nodes (Go `hiccup`, `hiccupProps` in scripts_slots.go):
//! `[:vstack {:gap 8} [:label "hi"]]` → `{"type": "vstack", "props": {"gap": 8}, "kids": [...]}`.

use sb_lisp::{pr, type_name, Map, Value};
use serde_json::{Map as JsonMap, Value as Json};

use crate::convert::{name_str, to_go};
use crate::util::camel;

/// Go `hiccup`.
pub fn hiccup(v: &Value) -> Result<JsonMap<String, Json>, String> {
    match v {
        Value::Str(s) => {
            let mut m = JsonMap::new();
            m.insert("type".into(), Json::String("label".into()));
            m.insert("text".into(), Json::String(s.to_string()));
            Ok(m)
        }
        Value::Vector(x) => {
            if x.is_empty() {
                return Err("an empty vector is not a node".to_string());
            }
            let Value::Keyword(kwd) = &x[0] else {
                return Err(format!("a node starts with a keyword such as :vstack, not {}", pr(&x[0])));
            };
            let ty = kwd.as_str().to_string();
            let mut node = JsonMap::new();
            node.insert("type".into(), Json::String(ty.clone()));
            let mut rest: &[Value] = &x[1..];
            if let Some(Value::Map(props)) = rest.first() {
                hiccup_props(&mut node, props)?;
                rest = &rest[1..];
            }
            let text = sb_uiscript::TEXT_TYPES.get(ty.as_str()).copied().unwrap_or(false);
            let mut kids: Vec<Json> = Vec::new();
            add_kids(&mut node, &mut kids, text, rest)?;
            if !kids.is_empty() {
                node.insert("kids".into(), Json::Array(kids));
            }
            Ok(node)
        }
        _ => Err(format!("a slot returns a node such as [:vstack {{}} ...], not a {}", type_name(v))),
    }
}

fn add_kids(node: &mut JsonMap<String, Json>, kids: &mut Vec<Json>, text: bool, items: &[Value]) -> Result<(), String> {
    for it in items {
        match it {
            Value::Nil => {}
            Value::List(l) => add_kids(node, kids, text, &l.items)?,
            Value::Vector(k) => {
                if k.is_empty() {
                    continue;
                }
                if !matches!(k[0], Value::Keyword(_)) {
                    add_kids(node, kids, text, k)?;
                    continue;
                }
                kids.push(Json::Object(hiccup(it)?));
            }
            Value::Str(_) | Value::Int(_) | Value::Float(_) | Value::Keyword(_) | Value::Bool(_) => {
                let s = name_str(it);
                if text && !node.contains_key("text") {
                    node.insert("text".into(), Json::String(s));
                    continue;
                }
                let mut m = JsonMap::new();
                m.insert("type".into(), Json::String("label".into()));
                m.insert("text".into(), Json::String(s));
                kids.push(Json::Object(m));
            }
            _ => return Err(format!("a {} cannot be a child node", type_name(it))),
        }
    }
    Ok(())
}

/// Go `hiccupProps`: kebab-case props become camelCase; `:on-click` becomes an action.
pub fn hiccup_props(node: &mut JsonMap<String, Json>, props: &Map) -> Result<(), String> {
    let mut out = JsonMap::new();
    for (k, val) in props.iter() {
        let name = camel(&name_str(k));
        match name.as_str() {
            "onClick" => {
                let Some(m) = val.as_map() else {
                    return Err(":on-click takes {:action :name ...}".to_string());
                };
                let mut act = JsonMap::new();
                for (ak, av) in m.iter() {
                    let mut s = name_str(av);
                    let key = name_str(ak);
                    if key == "action" {
                        s = s.replace('-', "_");
                    }
                    act.insert(key, Json::String(s));
                }
                node.insert("onClick".into(), Json::Object(act));
            }
            "text" | "if" | "each" | "as" => {
                node.insert(name.clone(), Json::String(name_str(val)));
            }
            _ => {
                let g = to_go(val).map_err(|e| format!("prop :{}: {e}", name_str(k)))?;
                out.insert(name, g);
            }
        }
    }
    if !out.is_empty() {
        node.insert("props".into(), Json::Object(out));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go `TestHiccup`.
    #[test]
    fn hiccup() {
        let v = sb_lisp::Interp::new()
            .eval_string(
                "t",
                r#"[:vstack {:gap 8 :row-height 30} [:label "hi"] (list [:button {:on-click {:action :run-command :command "x"}} "Go"]) "loose" nil]"#,
            )
            .unwrap();
        let g = super::hiccup(&v).unwrap();
        let kids = g["kids"].as_array().unwrap();
        let props = g["props"].as_object().unwrap();
        let btn = kids[1].as_object().unwrap();
        assert!(
            g["type"] == "vstack"
                && props["rowHeight"] == 30.0
                && kids.len() == 3
                && kids[0]["text"] == "hi"
                && btn["text"] == "Go"
                && btn["onClick"]["action"] == "run_command"
                && kids[2]["type"] == "label",
            "{g:#?}"
        );
        if super::hiccup(&Value::vector(vec![Value::str("vstack")])).is_ok() {
            panic!("a node without a keyword passed");
        }
    }

    #[test]
    fn hiccup_errors_and_flattening() {
        let e = super::hiccup(&Value::vector(vec![])).unwrap_err();
        assert_eq!(e, "an empty vector is not a node");
        let e = super::hiccup(&Value::Int(3)).unwrap_err();
        assert!(e.contains("not a number"), "{e}");
        let v = sb_lisp::Interp::new().eval_string("t", r#"[:hstack [[:label "a"] [:label "b"]] []]"#).unwrap();
        let g = super::hiccup(&v).unwrap();
        assert_eq!(g["kids"].as_array().unwrap().len(), 2);
        let v = sb_lisp::Interp::new().eval_string("t", r#"[:vstack {:on-click 3}]"#).unwrap();
        assert!(super::hiccup(&v).unwrap_err().contains(":on-click takes"));
        let v = sb_lisp::Interp::new().eval_string("t", r#"[:vstack (atom 1)]"#).unwrap();
        assert!(super::hiccup(&v).unwrap_err().contains("cannot be a child node"));
        let v = sb_lisp::Interp::new().eval_string("t", r#"[:label {:if "x"} :sym 2]"#).unwrap();
        let g = super::hiccup(&v).unwrap();
        assert_eq!(g["text"], "sym");
        assert_eq!(g["if"], "x");
        assert_eq!(g["kids"][0]["text"], "2");
    }
}
