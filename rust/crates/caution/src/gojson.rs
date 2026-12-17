//! Byte-compatible Go `encoding/json` output.
//!
//! serde handles struct field order (declaration order, as in Go). This formatter adds the
//! two things serde_json does differently from Go: float formatting (`3` not `3.0`, `1e+21`,
//! `1e-7`) and HTML-safe string escaping (`<`, `>`, `&`, U+2028, U+2029). Maps are written in
//! sorted key order through [`Sorted`], whatever serde_json's `preserve_order` feature says.

use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::ser::Formatter;
use serde_json::Value;
use std::io;

pub(crate) struct GoFormatter;

impl Formatter for GoFormatter {
    fn write_f64<W: ?Sized + io::Write>(&mut self, w: &mut W, f: f64) -> io::Result<()> {
        w.write_all(go_float(f).as_bytes())
    }
    fn write_f32<W: ?Sized + io::Write>(&mut self, w: &mut W, f: f32) -> io::Result<()> {
        w.write_all(go_float(f as f64).as_bytes())
    }
    fn write_string_fragment<W: ?Sized + io::Write>(&mut self, w: &mut W, frag: &str) -> io::Result<()> {
        let mut start = 0;
        for (i, c) in frag.char_indices() {
            let esc = match c {
                '<' => "\\u003c",
                '>' => "\\u003e",
                '&' => "\\u0026",
                '\u{2028}' => "\\u2028",
                '\u{2029}' => "\\u2029",
                _ => continue,
            };
            w.write_all(frag[start..i].as_bytes())?;
            w.write_all(esc.as_bytes())?;
            start = i + c.len_utf8();
        }
        w.write_all(frag[start..].as_bytes())
    }
}

/// Go's `strconv.AppendFloat(f, 'f' or 'e', -1, 64)` as used by encoding/json.
pub(crate) fn go_float(f: f64) -> String {
    if !f.is_finite() {
        return "null".into();
    }
    let abs = f.abs();
    if abs != 0.0 && !(1e-6..1e21).contains(&abs) {
        let s = format!("{:e}", f);
        let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
        let exp: i32 = exp.parse().unwrap_or(0);
        if exp < 0 {
            format!("{mant}e-{}", -exp)
        } else {
            format!("{mant}e+{exp:02}")
        }
    } else {
        format!("{}", f)
    }
}

/// Serialises a `Value` with object keys sorted, like Go's map encoding.
pub(crate) struct Sorted<'a>(pub &'a Value);

impl Serialize for Sorted<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                let mut map = s.serialize_map(Some(keys.len()))?;
                for k in keys {
                    map.serialize_entry(k, &Sorted(&m[k]))?;
                }
                map.end()
            }
            Value::Array(a) => {
                let mut seq = s.serialize_seq(Some(a.len()))?;
                for v in a {
                    seq.serialize_element(&Sorted(v))?;
                }
                seq.end()
            }
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    s.serialize_i64(i)
                } else if let Some(u) = n.as_u64() {
                    s.serialize_u64(u)
                } else {
                    s.serialize_f64(n.as_f64().unwrap_or(0.0))
                }
            }
            v => v.serialize(s),
        }
    }
}

/// Encodes `v` exactly like Go's `json.Marshal`.
pub(crate) fn marshal<T: Serialize + ?Sized>(v: &T) -> Vec<u8> {
    let mut out = Vec::with_capacity(128);
    let mut ser = serde_json::Serializer::with_formatter(&mut out, GoFormatter);
    if let Err(e) = v.serialize(&mut ser) {
        log::warn!("caution: json encode failed: {e}");
    }
    out
}

/// Like gorilla's `WriteJSON` (`json.NewEncoder(w).Encode(v)`): Marshal plus a newline.
pub(crate) fn encode_line<T: Serialize + ?Sized>(v: &T) -> Vec<u8> {
    let mut b = marshal(v);
    b.push(b'\n');
    b
}

pub(crate) fn marshal_string<T: Serialize + ?Sized>(v: &T) -> String {
    String::from_utf8(marshal(v)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn floats_like_go() {
        for (f, want) in [
            (3.0, "3"),
            (0.5, "0.5"),
            (-0.0, "-0"),
            (1e21, "1e+21"),
            (1.5e-7, "1.5e-7"),
            (1e-6, "0.000001"),
            (123456789.0, "123456789"),
            (1e20, "100000000000000000000"),
            (2.5e-10, "2.5e-10"),
            (0.1 + 0.2, "0.30000000000000004"),
        ] {
            assert_eq!(go_float(f), want, "{f}");
        }
    }

    #[test]
    fn strings_and_maps_like_go() {
        let v = json!({"b": "<a&b>\u{2028}", "a": [1, 2.0, "x\n\u{1}\u{8}"]});
        assert_eq!(
            marshal_string(&Sorted(&v)),
            r#"{"a":[1,2,"x\n\u0001\b"],"b":"\u003ca\u0026b\u003e\u2028"}"#
        );
    }
}
