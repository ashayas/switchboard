use crate::binding::{check_text, quote, resolve, whole_binding, Condition, Vars};
use crate::*;
use serde_json::Value;
use std::collections::BTreeMap;

pub fn parse(raw: impl AsRef<[u8]>) -> std::result::Result<Interface, Vec<String>> {
    let raw = raw.as_ref();
    if raw.len() > MAX_BYTES {
        return Err(vec![format!(
            "the interface is {} bytes; the limit is {MAX_BYTES}",
            raw.len()
        )]);
    }
    let (v, offset) = wire::read(raw).map_err(|e| vec![format!("invalid interface JSON: {e}")])?;
    let ui = wire::interface(&v, true).map_err(|e| vec![format!("invalid interface JSON: {e}")])?;
    // json.Decoder.More ignores trailing closing delimiters, but flags every
    // other non-space byte. ParseNode intentionally does not call More at all.
    if raw[offset..]
        .iter()
        .copied()
        .find(|b| !b" \t\r\n".contains(b))
        .is_some_and(|b| b != b']' && b != b'}')
    {
        return Err(vec![
            "invalid interface JSON: extra data after the interface".into(),
        ]);
    }
    let errs = ui.check();
    if errs.is_empty() {
        Ok(ui)
    } else {
        Err(errs)
    }
}
pub fn parse_node(slot: &str, raw: impl AsRef<[u8]>) -> std::result::Result<Node, Vec<String>> {
    let (v, _) = wire::read(raw.as_ref()).map_err(|e| vec![format!("invalid node: {e}")])?;
    let mut n = Node::default();
    wire::node(&v, &mut n, true, "").map_err(|e| vec![format!("invalid node: {e}")])?;
    let ui = Interface {
        name: "scripts".into(),
        slots: Some(BTreeMap::from([(slot.into(), Some(n.clone()))])),
    };
    let errs = ui.check();
    if errs.is_empty() {
        Ok(n)
    } else {
        Err(errs)
    }
}
/// Validate a save/replace name against the saved-name registry.
pub fn check_name<T>(name: &str, saved: &BTreeMap<String, T>) -> Result<()> {
    if name.trim().is_empty() {
        return Err(Error("the interface needs a name".into()));
    }
    if name.trim().eq_ignore_ascii_case(DEFAULT_NAME) {
        return Err(Error(format!(
            "{} is reserved for the built-in interface",
            quote(DEFAULT_NAME)
        )));
    }
    if !saved.contains_key(name) && saved.len() >= MAX_INTERFACES {
        return Err(Error(format!(
            "{} interfaces are saved, the limit; delete one first",
            saved.len()
        )));
    }
    Ok(())
}
impl Interface {
    /// Validate a programmatically constructed interface; errors are ordered by
    /// slot, then node traversal, with property names sorted lexicographically.
    pub fn check(&self) -> Vec<String> {
        let mut c = Checker::default();
        if self.name.trim().is_empty() {
            c.fail("name", "the interface needs a name")
        } else if self.name.trim().eq_ignore_ascii_case(DEFAULT_NAME) {
            c.fail(
                "name",
                format!(
                    "{} is reserved for the built-in interface",
                    quote(DEFAULT_NAME)
                ),
            )
        }
        if let Some(slots) = &self.slots {
            for (slot, n) in slots {
                let at = format!("slots.{slot}");
                if !SLOTS.contains_key(slot.as_str()) {
                    c.fail(
                        &at,
                        "unknown slot; slots are header, board, tile, railRow and empty",
                    );
                    continue;
                }
                let Some(n) = n else {
                    c.fail(&at, "the slot is empty");
                    continue;
                };
                let mut vars = Vars::new();
                if SESSION_SLOTS.contains_key(slot.as_str()) {
                    vars.insert("s".into(), SESSION_FIELD.clone());
                }
                c.node(&at, Some(n), &vars);
            }
        }
        c.errs
    }
}
#[derive(Default)]
struct Checker {
    errs: Vec<String>,
}
impl Checker {
    fn fail(&mut self, at: &str, msg: impl AsRef<str>) {
        self.errs.push(format!("{at}: {}", msg.as_ref()))
    }
    fn node(&mut self, at: &str, n: Option<&Node>, outer: &Vars) {
        let Some(n) = n else {
            self.fail(at, "null node");
            return;
        };
        if !NATIVE_TYPES.contains_key(n.r#type.as_str())
            && !COMPONENTS.contains_key(n.r#type.as_str())
        {
            self.fail(
                &format!("{at}.type"),
                format!("unknown node type {}", quote(&n.r#type)),
            );
            return;
        }
        let mut vars = outer.clone();
        if !n.each.is_empty() {
            match resolve(&n.each, outer) {
                Err(e) => self.fail(&format!("{at}.each"), e.to_string()),
                Ok(f) if f.kind != Kind::List => {
                    self.fail(&format!("{at}.each"), format!("{} is not a list", n.each))
                }
                Ok(_) if n.r#as.is_empty() => {
                    self.fail(&format!("{at}.as"), "each needs as, the name for one item")
                }
                Ok(_) if !IDENT.is_match(&n.r#as) => self.fail(
                    &format!("{at}.as"),
                    format!("{} is not a plain name", quote(&n.r#as)),
                ),
                Ok(_) if ROOT_FIELD.fields.contains_key(&n.r#as) || vars.contains_key(&n.r#as) => {
                    self.fail(
                        &format!("{at}.as"),
                        format!("{} is already a data name", quote(&n.r#as)),
                    )
                }
                Ok(f) => {
                    if let Some(item) = f.item {
                        vars.insert(n.r#as.clone(), *item);
                    }
                }
            }
        } else if !n.r#as.is_empty() {
            self.fail(&format!("{at}.as"), "as needs each")
        }
        if !n.r#if.is_empty() {
            if let Err(e) = Condition::parse(&n.r#if).and_then(|c| c.check(&vars)) {
                self.fail(&format!("{at}.if"), e.to_string())
            }
        }
        if !n.text.is_empty() {
            if !TEXT_TYPES.contains_key(n.r#type.as_str()) {
                self.fail(&format!("{at}.text"), format!("{} has no text", n.r#type))
            } else if let Err(e) = check_text(&n.text, &vars) {
                self.fail(&format!("{at}.text"), e.to_string())
            }
        }
        if !n.kids.is_empty() && !CONTAINERS.contains_key(n.r#type.as_str()) {
            self.fail(
                &format!("{at}.kids"),
                format!("{} cannot hold kids", n.r#type),
            )
        }
        if n.r#type == "table" {
            self.props(&format!("{at}.props"), n, outer);
            self.table(at, n)
        } else {
            self.props(&format!("{at}.props"), n, &vars)
        }
        if let Some(a) = &n.on_click {
            self.action(&format!("{at}.onClick"), a, &vars)
        }
        for (i, k) in n.kids.iter().enumerate() {
            self.node(&format!("{at}.kids[{i}]"), k.as_ref(), &vars)
        }
    }
    fn props(&mut self, at: &str, n: &Node, vars: &Vars) {
        let allowed = if COMPONENTS.contains_key(n.r#type.as_str()) {
            &*SIZE_PROPS
        } else {
            &*COMMON_PROPS
        };
        for (k, v) in &n.props {
            let kind = allowed
                .get(k.as_str())
                .copied()
                .or_else(|| {
                    TYPE_PROPS
                        .get(n.r#type.as_str())
                        .and_then(|m| m.get(k.as_str()))
                        .copied()
                })
                .or_else(|| {
                    if k == "session" && COMPONENT_NEEDS_SESSION.contains_key(n.r#type.as_str()) {
                        Some(PropKind::Text)
                    } else {
                        None
                    }
                });
            let path = format!("{at}.{k}");
            let Some(kind) = kind else {
                self.fail(&path, format!("{} has no prop {}", n.r#type, quote(k)));
                continue;
            };
            if kind == PropKind::TableColumns {
                self.columns(&path, v, vars);
                continue;
            }
            if let Err(e) = check_prop(kind, v, vars) {
                self.fail(&path, e.to_string())
            }
        }
        if COMPONENT_NEEDS_SESSION.contains_key(n.r#type.as_str())
            && n.props
                .get("session")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .is_empty()
        {
            self.fail(
                &format!("{at}.session"),
                format!("{} needs a session", n.r#type),
            )
        }
    }
    fn table(&mut self, at: &str, n: &Node) {
        let Some(raw) = n.props.get("columns") else {
            self.fail(&format!("{at}.props.columns"), "a table needs columns");
            return;
        };
        if let Ok(cols) = columns(raw) {
            if cols.len() != n.kids.len() {
                self.fail(
                    &format!("{at}.kids"),
                    format!(
                        "the table has {} columns and {} kids; give one kid per column",
                        cols.len(),
                        n.kids.len()
                    ),
                )
            }
        }
        for (i, k) in n.kids.iter().enumerate() {
            if k.as_ref().is_some_and(|k| !k.each.is_empty()) {
                self.fail(
                    &format!("{at}.kids[{i}].each"),
                    "a table cell cannot repeat; put the each on a stack inside the cell",
                )
            }
        }
    }
    fn columns(&mut self, at: &str, v: &Value, vars: &Vars) {
        let list = match v.as_array() {
            Some(l) if !l.is_empty() => l,
            _ => {
                self.fail(at,r#"must be a list of columns such as [{"title": "State", "width": 24}, {"title": "Title", "weight": 2}]"#);
                return;
            }
        };
        for (i, item) in list.iter().enumerate() {
            let ca = format!("{at}[{i}]");
            let Some(m) = item.as_object() else {
                self.fail(
                    &ca,
                    r#"must be an object such as {"title": "Title", "weight": 2}"#,
                );
                continue;
            };
            let mut keys: Vec<_> = m.keys().collect();
            keys.sort();
            for k in keys {
                if !["title", "width", "weight", "align"].contains(&k.as_str()) {
                    self.fail(
                        &format!("{ca}.{k}"),
                        format!(
                            "a column has no {}; columns take title, width, weight and align",
                            quote(k)
                        ),
                    )
                }
            }
            if let Some(t) = m.get("title") {
                if let Some(s) = t.as_str() {
                    if let Err(e) = check_text(s, vars) {
                        self.fail(&format!("{ca}.title"), e.to_string())
                    }
                } else {
                    self.fail(&format!("{ca}.title"), "must be a string")
                }
            }
            for k in ["width", "weight"] {
                if let Some(v) = m.get(k) {
                    if !v.as_f64().is_some_and(|f| f > 0.0) {
                        self.fail(&format!("{ca}.{k}"), "must be a number above 0")
                    }
                }
            }
            if m.contains_key("width") && m.contains_key("weight") {
                self.fail(&ca, "a column takes width or weight, not both")
            }
            if let Some(a) = m.get("align") {
                if !ALIGNS.contains_key(a.as_str().unwrap_or("")) {
                    self.fail(
                        &format!("{ca}.align"),
                        "must be start, center, end or stretch",
                    )
                }
            }
        }
    }
    fn action(&mut self, at: &str, a: &Action, vars: &Vars) {
        let Some(&arg) = ACTIONS.get(a.action.as_str()) else {
            self.fail(
                &format!("{at}.action"),
                format!("unknown action {}", quote(&a.action)),
            );
            return;
        };
        for (key, val, want) in [
            ("session", &a.session, arg == ARG_SESSION),
            ("goal", &a.goal, arg == ARG_GOAL),
            ("command", &a.command, arg == ARG_COMMAND),
        ] {
            if want && val.trim().is_empty() {
                self.fail(&format!("{at}.{key}"), format!("{} needs {key}", a.action))
            } else if !want && !val.is_empty() {
                self.fail(
                    &format!("{at}.{key}"),
                    format!("{} takes no {key}", a.action),
                )
            } else if !val.is_empty() {
                if let Err(e) = check_text(val, vars) {
                    self.fail(&format!("{at}.{key}"), e.to_string())
                }
            }
        }
    }
}

/// Extract columns permissively, just like Go Columns: only list/object shape is
/// checked here. Strict column schema validation belongs to parse/parse_node.
pub fn columns(v: &Value) -> Result<Vec<Column>> {
    let list = v
        .as_array()
        .filter(|l| !l.is_empty())
        .ok_or_else(|| Error("columns must be a list".into()))?;
    list.iter()
        .enumerate()
        .map(|(i, v)| {
            let m = v
                .as_object()
                .ok_or_else(|| Error(format!("column {} is not an object", i + 1)))?;
            Ok(Column {
                title: m.get("title").and_then(Value::as_str).unwrap_or("").into(),
                width: m.get("width").and_then(Value::as_f64).unwrap_or(0.0),
                weight: m.get("weight").and_then(Value::as_f64).unwrap_or(0.0),
                align: m.get("align").and_then(Value::as_str).unwrap_or("").into(),
            })
        })
        .collect()
}
fn check_prop(kind: PropKind, v: &Value, vars: &Vars) -> Result<()> {
    use PropKind::*;
    if let Some(s) = v.as_str() {
        if matches!(kind, Num | Bool | Columns | Fraction) {
            let name = if kind == Bool {
                "true or false"
            } else {
                "number"
            };
            let path = whole_binding(s)
                .ok_or_else(|| Error(format!("must be a {name} or a single {{{{path}}}}")))?;
            let f = resolve(path, vars)?;
            let want = if kind == Bool {
                f.kind == Kind::Bool
            } else {
                matches!(f.kind, Kind::Num | Kind::Money)
            };
            if !want {
                return Err(Error(format!("{path} is not a {name}")));
            }
            return Ok(());
        }
    }
    let err = match kind {
        Num if !v.as_f64().is_some_and(|f| f >= 0.0) => Some("must be a number of 0 or more"),
        Columns
            if !v
                .as_f64()
                .is_some_and(|f| f >= 1.0 && f < 9223372036854775808.0 && f.trunc() == f) =>
        {
            Some("must be a whole number of 1 or more")
        }
        Fraction if !v.as_f64().is_some_and(|f| (0.0..=1.0).contains(&f)) => {
            Some("must be a number from 0 to 1")
        }
        Bool if !v.is_boolean() => Some("must be true or false"),
        Colour
            if !HEX.is_match(v.as_str().unwrap_or(""))
                && !TOK_REF.is_match(v.as_str().unwrap_or("")) =>
        {
            Some("must be a theme token such as $accent or #rrggbb")
        }
        Align if !ALIGNS.contains_key(v.as_str().unwrap_or("")) => {
            Some("must be start, center, end or stretch")
        }
        Anchor if !ANCHORS.contains_key(v.as_str().unwrap_or("")) => {
            Some("must be fill, center, top, bottom, left or right")
        }
        DataURI if !v.as_str().unwrap_or("").starts_with("data:image/") => {
            Some("must be a data:image/ URI")
        }
        Text => {
            return check_text(
                v.as_str().ok_or_else(|| Error("must be a string".into()))?,
                vars,
            )
        }
        _ => None,
    };
    if let Some(e) = err {
        Err(Error(e.into()))
    } else {
        Ok(())
    }
}
