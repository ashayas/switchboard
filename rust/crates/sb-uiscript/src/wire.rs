//! Go-compatible structural decoding: ordered duplicate keys, null zero values,
//! case-insensitive struct keys, and strictness only at the parse entry points.
use crate::{Action, Interface, Node};
use serde::{
    de::{self, MapAccess, SeqAccess, Visitor},
    Deserialize, Deserializer,
};
use serde_json::Value;
use std::{collections::BTreeMap, fmt};

#[derive(Debug)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}
impl Json {
    fn kind(&self) -> &str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "bool",
            Self::Number(_) => "number",
            Self::String(_) => "string",
            Self::Array(_) => "array",
            Self::Object(_) => "object",
        }
    }
    fn value(&self) -> std::result::Result<Value, String> {
        Ok(match self {
            Self::Null => Value::Null,
            Self::Bool(v) => Value::Bool(*v),
            Self::String(v) => Value::String(v.clone()),
            Self::Number(s) => {
                let n = s
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| {
                        format!("cannot unmarshal number {s} into Go value of type float64")
                    })?;
                Value::Number(serde_json::Number::from_f64(n).unwrap())
            }
            Self::Array(a) => Value::Array(
                a.iter()
                    .map(Self::value)
                    .collect::<std::result::Result<_, _>>()?,
            ),
            Self::Object(m) => {
                let mut out = serde_json::Map::new();
                for (k, v) in m {
                    out.insert(k.clone(), v.value()?);
                }
                Value::Object(out)
            }
        })
    }
}
impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Json;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("JSON")
            }
            fn visit_unit<E: de::Error>(self) -> std::result::Result<Json, E> {
                Ok(Json::Null)
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> std::result::Result<Json, E> {
                Ok(Json::Bool(v))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> std::result::Result<Json, E> {
                Ok(Json::Number(v.to_string()))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> std::result::Result<Json, E> {
                Ok(Json::Number(v.to_string()))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> std::result::Result<Json, E> {
                Ok(Json::Number(v.to_string()))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<Json, E> {
                Ok(Json::String(v.into()))
            }
            fn visit_string<E: de::Error>(self, v: String) -> std::result::Result<Json, E> {
                Ok(Json::String(v))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> std::result::Result<Json, A::Error> {
                let mut out = Vec::new();
                while let Some(v) = a.next_element()? {
                    out.push(v)
                }
                Ok(Json::Array(out))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> std::result::Result<Json, A::Error> {
                let mut out = Vec::new();
                while let Some(v) = a.next_entry()? {
                    out.push(v)
                }
                Ok(Json::Object(out))
            }
        }
        d.deserialize_any(V)
    }
}

/// Parses one JSON value, retaining object member order and duplicate keys.
/// This small scanner uses Go's syntax diagnostics rather than serde's wording.
pub(crate) fn read(raw: &[u8]) -> std::result::Result<(Json, usize), String> {
    struct Parser<'a> {
        b: &'a [u8],
        i: usize,
        depth: usize,
    }
    impl Parser<'_> {
        fn ws(&mut self) {
            while self.i < self.b.len() && b" \t\r\n".contains(&self.b[self.i]) {
                self.i += 1
            }
        }
        fn bad(&self, context: &str) -> String {
            if self.i == self.b.len() {
                "unexpected EOF".into()
            } else {
                format!("invalid character {} {context}", quote_byte(self.b[self.i]))
            }
        }
        fn string(&mut self) -> std::result::Result<String, String> {
            self.i += 1;
            let mut out = String::new();
            let mut start = self.i;
            while self.i < self.b.len() {
                let ch = self.b[self.i];
                if ch == b'"' {
                    out.push_str(&String::from_utf8_lossy(&self.b[start..self.i]));
                    self.i += 1;
                    return Ok(out);
                }
                if ch < 32 {
                    return Err(self.bad("in string literal"));
                }
                if ch != b'\\' {
                    self.i += 1;
                    continue;
                }
                out.push_str(&String::from_utf8_lossy(&self.b[start..self.i]));
                self.i += 1;
                if self.i == self.b.len() {
                    return Err("unexpected EOF".into());
                }
                let e = self.b[self.i];
                self.i += 1;
                match e {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{8}'),
                    b'f' => out.push('\u{c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let u = self.hex()?;
                        let mut cp = u as u32;
                        if (0xd800..=0xdbff).contains(&u) {
                            if self.b.get(self.i..self.i + 2) == Some(b"\\u") {
                                let old = self.i;
                                self.i += 2;
                                let v = self.hex()?;
                                if (0xdc00..=0xdfff).contains(&v) {
                                    cp = 0x10000
                                        + (((u - 0xd800) as u32) << 10)
                                        + (v - 0xdc00) as u32
                                } else {
                                    self.i = old;
                                    cp = 0xfffd
                                }
                            } else {
                                cp = 0xfffd
                            }
                        }
                        out.push(char::from_u32(cp).unwrap_or('\u{fffd}'));
                    }
                    _ => {
                        self.i -= 1;
                        return Err(self.bad("in string escape code"));
                    }
                }
                start = self.i;
            }
            Err("unexpected EOF".into())
        }
        fn hex(&mut self) -> std::result::Result<u16, String> {
            let mut n = 0;
            for _ in 0..4 {
                let Some(&b) = self.b.get(self.i) else {
                    return Err("unexpected EOF".into());
                };
                let Some(v) = (b as char).to_digit(16) else {
                    return Err(self.bad("in \\u hexadecimal character escape"));
                };
                n = n * 16 + v as u16;
                self.i += 1
            }
            Ok(n)
        }
        fn val(&mut self) -> std::result::Result<Json, String> {
            self.ws();
            let Some(&ch) = self.b.get(self.i) else {
                return Err("EOF".into());
            };
            match ch {
                b'"' => Ok(Json::String(self.string()?)),
                b'n' | b't' | b'f' => {
                    let word: &[u8] = match ch {
                        b'n' => b"null",
                        b't' => b"true",
                        _ => b"false",
                    };
                    for &want in word {
                        if self.b.get(self.i) != Some(&want) {
                            return Err(self.bad(&format!(
                                "in literal {} (expecting {})",
                                String::from_utf8_lossy(word),
                                quote_byte(want)
                            )));
                        }
                        self.i += 1
                    }
                    Ok(match ch {
                        b'n' => Json::Null,
                        b't' => Json::Bool(true),
                        _ => Json::Bool(false),
                    })
                }
                b'[' | b'{' => {
                    self.depth += 1;
                    if self.depth > 10000 {
                        return Err(self.bad("exceeded max depth"));
                    }
                    self.i += 1;
                    self.ws();
                    let close = if ch == b'[' { b']' } else { b'}' };
                    let mut arr = Vec::new();
                    let mut obj = Vec::new();
                    if self.b.get(self.i) == Some(&close) {
                        self.i += 1;
                        self.depth -= 1;
                        return Ok(if ch == b'[' {
                            Json::Array(arr)
                        } else {
                            Json::Object(obj)
                        });
                    }
                    loop {
                        self.ws();
                        if ch == b'{' {
                            if self.b.get(self.i) != Some(&b'"') {
                                return Err(self.bad("looking for beginning of object key string"));
                            }
                            let key = self.string()?;
                            self.ws();
                            if self.b.get(self.i) != Some(&b':') {
                                return Err(self.bad("after object key"));
                            }
                            self.i += 1;
                            let value = self.val().map_err(|e| {
                                if e == "EOF" {
                                    "unexpected EOF".into()
                                } else {
                                    e
                                }
                            })?;
                            obj.push((key, value));
                        } else {
                            arr.push(self.val().map_err(|e| {
                                if e == "EOF" {
                                    "unexpected EOF".into()
                                } else {
                                    e
                                }
                            })?)
                        }
                        self.ws();
                        if self.b.get(self.i) == Some(&close) {
                            self.i += 1;
                            break;
                        }
                        if self.b.get(self.i) != Some(&b',') {
                            return Err(self.bad(if ch == b'[' {
                                "after array element"
                            } else {
                                "after object key:value pair"
                            }));
                        }
                        self.i += 1;
                    }
                    self.depth -= 1;
                    Ok(if ch == b'[' {
                        Json::Array(arr)
                    } else {
                        Json::Object(obj)
                    })
                }
                b'-' | b'0'..=b'9' => {
                    let start = self.i;
                    if ch == b'-' {
                        self.i += 1
                    }
                    match self.b.get(self.i) {
                        Some(b'0') => self.i += 1,
                        Some(b'1'..=b'9') => {
                            self.i += 1;
                            while self.b.get(self.i).is_some_and(u8::is_ascii_digit) {
                                self.i += 1
                            }
                        }
                        _ => return Err(self.bad("in numeric literal")),
                    }
                    if self.b.get(self.i) == Some(&b'.') {
                        self.i += 1;
                        if !self.b.get(self.i).is_some_and(u8::is_ascii_digit) {
                            return Err(self.bad("after decimal point in numeric literal"));
                        }
                        while self.b.get(self.i).is_some_and(u8::is_ascii_digit) {
                            self.i += 1
                        }
                    }
                    if self.b.get(self.i).is_some_and(|b| *b == b'e' || *b == b'E') {
                        self.i += 1;
                        if self.b.get(self.i).is_some_and(|b| *b == b'+' || *b == b'-') {
                            self.i += 1
                        }
                        if !self.b.get(self.i).is_some_and(u8::is_ascii_digit) {
                            return Err(self.bad("in exponent of numeric literal"));
                        }
                        while self.b.get(self.i).is_some_and(u8::is_ascii_digit) {
                            self.i += 1
                        }
                    }
                    Ok(Json::Number(
                        String::from_utf8_lossy(&self.b[start..self.i]).into_owned(),
                    ))
                }
                _ => Err(self.bad("looking for beginning of value")),
            }
        }
    }
    let mut p = Parser {
        b: raw,
        i: 0,
        depth: 0,
    };
    let v = p.val()?;
    Ok((v, p.i))
}
fn quote_byte(b: u8) -> String {
    match b {
        b'\'' => "'\\''".into(),
        b'\n' => "'\\n'".into(),
        b'\r' => "'\\r'".into(),
        b'\t' => "'\\t'".into(),
        b'\\' => "'\\\\'".into(),
        0..=31 | 127 => format!("'\\x{b:02x}'"),
        _ => format!("'{}'", b as char),
    }
}

fn mismatch(v: &Json, path: &str, ty: &str) -> String {
    if path.is_empty() {
        format!("cannot unmarshal {} into Go value of type {ty}", v.kind())
    } else {
        format!(
            "cannot unmarshal {} into Go struct field {path} of type {ty}",
            v.kind()
        )
    }
}
fn string(v: &Json, out: &mut String, path: &str) -> std::result::Result<(), String> {
    match v {
        Json::Null => Ok(()),
        Json::String(s) => {
            *out = s.clone();
            Ok(())
        }
        _ => Err(mismatch(v, path, "string")),
    }
}
fn object<'a>(
    v: &'a Json,
    path: &str,
    ty: &str,
) -> std::result::Result<Option<&'a Vec<(String, Json)>>, String> {
    match v {
        Json::Null => Ok(None),
        Json::Object(m) => Ok(Some(m)),
        _ => Err(mismatch(v, path, ty)),
    }
}
fn child(path: &str, ty: &str, key: &str) -> String {
    if path.is_empty() {
        format!("{ty}.{key}")
    } else {
        format!("{path}.{key}")
    }
}

pub(crate) fn interface(v: &Json, strict: bool) -> std::result::Result<Interface, String> {
    let mut out = Interface::default();
    let Some(m) = object(v, "", "uiscript.Interface")? else {
        return Ok(out);
    };
    for (key, v) in m {
        match key.to_ascii_lowercase().as_str() {
            "name" => string(v, &mut out.name, "Interface.name")?,
            "slots" => {
                if matches!(v, Json::Null) {
                    out.slots = None;
                    continue;
                }
                let m = object(v, "Interface.slots", "map[string]*uiscript.Node")?.unwrap();
                let slots = out.slots.get_or_insert_with(BTreeMap::new);
                for (k, v) in m {
                    let n = if matches!(v, Json::Null) {
                        None
                    } else {
                        let mut n = Node::default();
                        node(v, &mut n, strict, "Interface.slots")?;
                        Some(n)
                    };
                    slots.insert(k.clone(), n);
                }
            }
            _ if strict => return Err(format!("unknown field {key:?}")),
            _ => {}
        }
    }
    Ok(out)
}
pub(crate) fn node(
    v: &Json,
    out: &mut Node,
    strict: bool,
    path: &str,
) -> std::result::Result<(), String> {
    let Some(m) = object(v, path, "uiscript.Node")? else {
        return Ok(());
    };
    for (key, v) in m {
        let key_lower = key.to_ascii_lowercase();
        let at = child(
            path,
            "Node",
            match key_lower.as_str() {
                "onclick" => "onClick",
                s => s,
            },
        );
        match key_lower.as_str() {
            "type" => string(v, &mut out.r#type, &at)?,
            "text" => string(v, &mut out.text, &at)?,
            "each" => string(v, &mut out.each, &at)?,
            "as" => string(v, &mut out.r#as, &at)?,
            "if" => string(v, &mut out.r#if, &at)?,
            "props" => {
                if matches!(v, Json::Null) {
                    out.props.clear();
                    continue;
                }
                let m = object(v, &at, "map[string]interface {}")?.unwrap();
                for (k, v) in m {
                    out.props.insert(k.clone(), v.value()?);
                }
            }
            "kids" => {
                out.kids = match v {
                    Json::Null => Vec::new(),
                    Json::Array(a) => a
                        .iter()
                        .map(|v| {
                            if matches!(v, Json::Null) {
                                Ok(None)
                            } else {
                                let mut n = Node::default();
                                node(v, &mut n, strict, &at)?;
                                Ok(Some(n))
                            }
                        })
                        .collect::<std::result::Result<_, String>>()?,
                    _ => return Err(mismatch(v, &at, "[]*uiscript.Node")),
                }
            }
            "onclick" => {
                if matches!(v, Json::Null) {
                    out.on_click = None
                } else {
                    action(
                        v,
                        out.on_click.get_or_insert_with(Action::default),
                        strict,
                        &at,
                    )?
                }
            }
            _ if strict => return Err(format!("unknown field {key:?}")),
            _ => {}
        }
    }
    Ok(())
}
fn action(v: &Json, out: &mut Action, strict: bool, path: &str) -> std::result::Result<(), String> {
    let Some(m) = object(v, path, "uiscript.Action")? else {
        return Ok(());
    };
    for (key, v) in m {
        let lower = key.to_ascii_lowercase();
        let at = child(path, "Action", &lower);
        let field = match lower.as_str() {
            "action" => &mut out.action,
            "session" => &mut out.session,
            "goal" => &mut out.goal,
            "command" => &mut out.command,
            _ if strict => return Err(format!("unknown field {key:?}")),
            _ => continue,
        };
        string(v, field, &at)?;
    }
    Ok(())
}
impl<'de> Deserialize<'de> for Interface {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        interface(&Json::deserialize(d)?, false).map_err(de::Error::custom)
    }
}
impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let mut n = Node::default();
        node(&Json::deserialize(d)?, &mut n, false, "").map_err(de::Error::custom)?;
        Ok(n)
    }
}
impl<'de> Deserialize<'de> for Action {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let mut a = Action::default();
        action(&Json::deserialize(d)?, &mut a, false, "").map_err(de::Error::custom)?;
        Ok(a)
    }
}
