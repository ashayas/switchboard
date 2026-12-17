use crate::{Action, Error, Field, Kind, Node, Result, PATH, ROOT_FIELD, SESSION_FIELD};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) type Vars = BTreeMap<String, Field>;

/// Go's strconv.Quote spelling used in user-facing diagnostics.
pub(crate) fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{7}' => out.push_str("\\a"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\u{b}' => out.push_str("\\v"),
            c if c.is_control() && (c as u32) < 256 => {
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c if c.is_control() || (c.is_whitespace() && c != ' ') => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub(crate) fn resolve(path: &str, vars: &Vars) -> Result<Field> {
    if !PATH.is_match(path) {
        return Err(Error(format!("{} is not a path", quote(path))));
    }
    let mut parts = path.split('.');
    let first = parts.next().unwrap();
    let mut f = vars.get(first).or_else(|| ROOT_FIELD.fields.get(first));
    for p in parts {
        f = f
            .filter(|f| f.kind == Kind::Obj)
            .and_then(|f| f.fields.get(p));
    }
    f.cloned()
        .ok_or_else(|| Error(format!("unknown path {path}")))
}
#[derive(Debug)]
pub(crate) enum Piece<'a> {
    Lit(&'a str),
    Path(&'a str),
}
pub(crate) fn split_bindings(mut s: &str) -> Result<Vec<Piece<'_>>> {
    let mut out = Vec::new();
    loop {
        let Some(i) = s.find("{{") else {
            if !s.is_empty() {
                out.push(Piece::Lit(s))
            }
            return Ok(out);
        };
        if i > 0 {
            out.push(Piece::Lit(&s[..i]))
        }
        let Some(j) = s[i + 2..].find("}}") else {
            return Err(Error(format!("unclosed {{{{ in {}", quote(s))));
        };
        let path = s[i + 2..i + 2 + j].trim();
        if !PATH.is_match(path) {
            return Err(Error(format!("{} is not a path", quote(path))));
        }
        out.push(Piece::Path(path));
        s = &s[i + 2 + j + 2..];
    }
}
pub(crate) fn whole_binding(s: &str) -> Option<&str> {
    let p = split_bindings(s).ok()?;
    match p.as_slice() {
        [Piece::Path(path)] => Some(*path),
        _ => None,
    }
}
pub(crate) fn check_text(s: &str, vars: &Vars) -> Result<()> {
    for p in split_bindings(s)? {
        if let Piece::Path(path) = p {
            if matches!(resolve(path, vars)?.kind, Kind::List | Kind::Obj) {
                return Err(Error(format!(
                    "{path} is a list or group and cannot go in text"
                )));
            }
        }
    }
    Ok(())
}

#[derive(Debug, Default)]
struct Cmp {
    not: bool,
    path: String,
    op: String,
    num: Option<f64>,
    text: Option<String>,
}
#[derive(Debug)]
pub(crate) struct Condition {
    or: Vec<Vec<Cmp>>,
}
fn lex(src: &str) -> Result<Vec<&str>> {
    let b = src.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        match b[i] {
            b' ' | b'\t' => i += 1,
            b'"' | b'\'' => {
                let Some(j) = src[i + 1..].find(b[i] as char) else {
                    return Err(Error(format!(
                        "condition {} has an unclosed string",
                        quote(src)
                    )));
                };
                out.push(&src[i..i + j + 2]);
                i += j + 2;
            }
            _ if ["&&", "||", "==", "!="]
                .iter()
                .any(|s| src[i..].starts_with(s)) =>
            {
                out.push(&src[i..i + 2]);
                i += 2;
            }
            b'!' | b'<' | b'>' => {
                out.push(&src[i..i + 1]);
                i += 1;
            }
            _ => {
                let mut j = i;
                while j < b.len() && !b" \t\"'&|=!<>".contains(&b[j]) {
                    j += 1
                }
                if j == i {
                    return Err(Error(format!(
                        "condition {}: unexpected '{}'",
                        quote(src),
                        b[i] as char
                    )));
                }
                out.push(&src[i..j]);
                i = j;
            }
        }
    }
    if out.is_empty() {
        return Err(Error("empty condition".into()));
    }
    Ok(out)
}
impl Condition {
    pub(crate) fn parse(src: &str) -> Result<Self> {
        let toks = lex(src)?;
        let mut or = Vec::new();
        let mut and = Vec::new();
        let mut i = 0;
        let early = || Error(format!("condition {} ends early", quote(src)));
        loop {
            let mut c = Cmp::default();
            if i >= toks.len() {
                return Err(early());
            }
            if toks[i] == "!" {
                c.not = true;
                i += 1;
                if i >= toks.len() {
                    return Err(early());
                }
            }
            if !PATH.is_match(toks[i]) {
                return Err(Error(format!(
                    "condition {}: expected a path, got {}",
                    quote(src),
                    toks[i]
                )));
            }
            c.path = toks[i].into();
            i += 1;
            if i < toks.len() && ["==", "!=", "<", ">"].contains(&toks[i]) {
                if c.not {
                    return Err(Error(format!(
                        "condition {}: ! cannot go before a comparison",
                        quote(src)
                    )));
                }
                c.op = toks[i].into();
                i += 1;
                if i >= toks.len() {
                    return Err(early());
                }
                let lit = toks[i];
                if lit.starts_with(['\'', '"']) {
                    c.text = Some(lit[1..lit.len() - 1].into())
                } else if let Some(n) = parse_float(lit) {
                    c.num = Some(n)
                } else {
                    return Err(Error(format!(
                        "condition {}: compare with a number or a quoted string, not {lit}",
                        quote(src)
                    )));
                }
                i += 1;
            }
            and.push(c);
            if i == toks.len() {
                or.push(and);
                return Ok(Self { or });
            }
            match toks[i] {
                "&&" => {}
                "||" => {
                    or.push(and);
                    and = Vec::new()
                }
                s => {
                    return Err(Error(format!(
                        "condition {}: expected && or ||, got {s}",
                        quote(src)
                    )))
                }
            }
            i += 1;
        }
    }
    pub(crate) fn check(&self, vars: &Vars) -> Result<()> {
        for and in &self.or {
            for c in and {
                let f = resolve(&c.path, vars)?;
                if c.op.is_empty() {
                    continue;
                }
                if c.num.is_some() && !matches!(f.kind, Kind::Num | Kind::Money) {
                    return Err(Error(format!("{} is not a number", c.path)));
                }
                if c.text.is_some() && f.kind != Kind::Str {
                    return Err(Error(format!("{} is not text", c.path)));
                }
                if c.text.is_some() && ["<", ">"].contains(&c.op.as_str()) {
                    return Err(Error(format!("{} only compares numbers", c.op)));
                }
            }
        }
        Ok(())
    }
}

// strconv.ParseFloat also accepts underscores and hexadecimal floating literals.
fn parse_float(src: &str) -> Option<f64> {
    let lower = src.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "nan" | "inf" | "+inf" | "-inf" | "infinity" | "+infinity" | "-infinity"
    ) {
        return src.parse().ok();
    }
    if src.contains('_') {
        let b = src.as_bytes();
        for (i, &c) in b.iter().enumerate() {
            if c == b'_'
                && (i == 0
                    || i + 1 == b.len()
                    || !b[i + 1].is_ascii_hexdigit()
                    || !(b[i - 1].is_ascii_hexdigit() || b[i - 1] == b'x' || b[i - 1] == b'X'))
            {
                return None;
            }
        }
    }
    let clean = src.replace('_', "");
    let unsigned = clean.trim_start_matches(['+', '-']);
    let n = if unsigned.starts_with("0x") || unsigned.starts_with("0X") {
        let (mant, exp) = unsigned[2..].split_once(['p', 'P'])?;
        let exp: i32 = exp.parse().ok()?;
        let mut val = 0.0;
        let mut frac = false;
        let mut scale = 1.0;
        let mut digits = 0;
        for c in mant.chars() {
            if c == '.' && !frac {
                frac = true;
                continue;
            }
            let d = c.to_digit(16)?;
            digits += 1;
            if frac {
                scale /= 16.0;
                val += d as f64 * scale
            } else {
                val = val * 16.0 + d as f64
            }
        }
        if digits == 0 {
            return None;
        }
        let n = val * 2f64.powi(exp);
        if clean.starts_with('-') {
            -n
        } else {
            n
        }
    } else {
        clean.parse::<f64>().ok()?
    };
    n.is_finite().then_some(n)
}

/// Numeric conversion accepts JSON numbers (integers and floats), never bools.
pub fn number(v: &Value) -> Option<f64> {
    v.as_f64()
}
/// JSON arrays represent both Go []any and []map[string]any.
pub fn items(v: &Value) -> Option<&[Value]> {
    v.as_array().map(Vec::as_slice)
}

/// Immutable, cheaply cloned scope. Root data and lexical parents are shared.
#[derive(Clone, Debug)]
pub struct Scope {
    inner: Arc<ScopeData>,
}
#[derive(Debug)]
struct ScopeData {
    root: Arc<Map<String, Value>>,
    parent: Option<Scope>,
    name: String,
    val: Value,
    field: Option<Field>,
}
impl PartialEq for Scope {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}
impl Eq for Scope {}

pub fn new_scope(root: Map<String, Value>, session: Option<Value>) -> Scope {
    Scope::new(root, session)
}
impl Scope {
    pub fn new(root: Map<String, Value>, session: Option<Value>) -> Self {
        let sc = Self {
            inner: Arc::new(ScopeData {
                root: Arc::new(root),
                parent: None,
                name: String::new(),
                val: Value::Null,
                field: None,
            }),
        };
        match session {
            Some(v) if !v.is_null() => sc.with("s", v, Some(SESSION_FIELD.clone())),
            _ => sc,
        }
    }
    fn with(&self, name: &str, val: Value, field: Option<Field>) -> Self {
        Self {
            inner: Arc::new(ScopeData {
                root: self.inner.root.clone(),
                parent: Some(self.clone()),
                name: name.into(),
                val,
                field,
            }),
        }
    }
    /// A missing or null value returns None. Schema metadata may be absent for
    /// runtime-only fields; lookup intentionally does not validate path syntax.
    pub fn lookup(&self, path: &str) -> Option<(&Value, Option<&Field>)> {
        let mut parts = path.split('.');
        let first = parts.next()?;
        let mut current = Some(self);
        let mut got = None;
        while let Some(sc) = current {
            if sc.inner.name == first {
                got = Some((&sc.inner.val, sc.inner.field.as_ref()));
                break;
            }
            current = sc.inner.parent.as_ref()
        }
        let (mut v, mut f) = got.or_else(|| {
            self.inner
                .root
                .get(first)
                .map(|v| (v, ROOT_FIELD.fields.get(first)))
        })?;
        for p in parts {
            v = v.as_object()?.get(p)?;
            f = f.and_then(|f| f.fields.get(p));
        }
        if v.is_null() {
            None
        } else {
            Some((v, f))
        }
    }
    pub fn interp(&self, s: &str) -> Result<String> {
        let mut out = String::new();
        for p in split_bindings(s)? {
            match p {
                Piece::Lit(s) => out.push_str(s),
                Piece::Path(path) => {
                    let Some((v, f)) = self.lookup(path) else {
                        continue;
                    };
                    let text = match v {
                        Value::String(s) => s.clone(),
                        Value::Bool(b) => b.to_string(),
                        Value::Number(_) => {
                            let n = number(v).unwrap();
                            if f.is_some_and(|f| f.kind == Kind::Money) {
                                format!("{n:.2}")
                            } else {
                                format!("{n}")
                            }
                        }
                        Value::Array(_) => {
                            return Err(Error(format!("{path}: cannot print a []interface {{}}")))
                        }
                        Value::Object(_) => {
                            return Err(Error(format!(
                                "{path}: cannot print a map[string]interface {{}}"
                            )))
                        }
                        Value::Null => unreachable!(),
                    };
                    out.push_str(&text);
                }
            }
        }
        Ok(out)
    }
    pub fn value(&self, v: &Value) -> Result<Value> {
        let Some(s) = v.as_str() else {
            return Ok(v.clone());
        };
        if let Some(path) = whole_binding(s) {
            return Ok(self
                .lookup(path)
                .map(|(v, _)| v.clone())
                .unwrap_or(Value::Null));
        }
        Ok(Value::String(self.interp(s)?))
    }
    pub fn action(&self, a: &Action) -> Result<Action> {
        Ok(Action {
            action: a.action.clone(),
            session: self.interp(&a.session)?,
            goal: self.interp(&a.goal)?,
            command: self.interp(&a.command)?,
        })
    }
    /// Evaluate a condition without a schema check, matching runtime Go behavior.
    pub fn cond(&self, src: &str) -> Result<bool> {
        let c = Condition::parse(src)?;
        for and in c.or {
            let mut all = true;
            for c in and {
                if !self.cmp(&c)? {
                    all = false;
                    break;
                }
            }
            if all {
                return Ok(true);
            }
        }
        Ok(false)
    }
    fn cmp(&self, c: &Cmp) -> Result<bool> {
        let got = self.lookup(&c.path).map(|(v, _)| v);
        if c.op.is_empty() {
            return Ok(got.is_some_and(truthy) != c.not);
        }
        if c.op == "<" || c.op == ">" {
            let Some(v) = got else { return Ok(false) };
            let (n, lit) = match (number(v), c.num) {
                (Some(n), Some(lit)) => (n, lit),
                _ => return Err(Error(format!("{} {} compares numbers only", c.path, c.op))),
            };
            return Ok(if c.op == "<" { n < lit } else { n > lit });
        }
        let eq = got.is_some_and(|v| {
            if let Some(n) = c.num {
                number(v) == Some(n)
            } else {
                v.as_str() == c.text.as_deref()
            }
        });
        Ok(eq == (c.op == "=="))
    }
    pub fn expand(&self, n: &Node) -> Result<Vec<Self>> {
        let mut scopes = vec![self.clone()];
        if !n.each.is_empty() {
            scopes.clear();
            if let Some((v, f)) = self.lookup(&n.each) {
                let list = items(v).ok_or_else(|| Error(format!("{} is not a list", n.each)))?;
                let item = f.and_then(|f| f.item.as_deref()).cloned();
                for v in list {
                    scopes.push(self.with(&n.r#as, v.clone(), item.clone()))
                }
            }
        }
        if n.r#if.is_empty() {
            return Ok(scopes);
        }
        let mut kept = Vec::new();
        for sc in scopes {
            if sc.cond(&n.r#if)? {
                kept.push(sc)
            }
        }
        Ok(kept)
    }
}
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Number(_) => number(v) != Some(0.0),
        Value::Array(l) => !l.is_empty(),
        Value::Object(_) => true,
    }
}
