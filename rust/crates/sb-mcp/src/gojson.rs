//! JSON output that matches Go's `encoding/json` byte for byte.
//!
//! Go sorts map keys, escapes `<`, `>`, `&`, U+2028 and U+2029, and prints
//! floats with `strconv.FormatFloat(f, 'f' or 'e', -1, 64)`. Tool schemas are
//! hashed (`toolHashes`) and the hashes live in state.json, so the bytes matter.
//!
//! Struct values serialize their fields in declaration order (as Go does);
//! `serde_json::Value` objects are always written with sorted keys, whatever
//! map type serde_json was built with.

use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::ser::{CharEscape, CompactFormatter, Formatter, PrettyFormatter};
use serde_json::Value;
use std::io::{self, Write};

/// `json.Marshal`.
pub fn marshal<T: Serialize + ?Sized>(v: &T) -> String {
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, GoFormatter(CompactFormatter));
    v.serialize(&mut ser).expect("json encode");
    String::from_utf8(out).expect("utf8")
}

/// `json.MarshalIndent(v, "", "  ")`.
pub fn marshal_indent<T: Serialize + ?Sized>(v: &T) -> String {
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(
        &mut out,
        GoFormatter(PrettyFormatter::with_indent(b"  ")),
    );
    v.serialize(&mut ser).expect("json encode");
    String::from_utf8(out).expect("utf8")
}

/// `json.Marshal` of a `Value`, with object keys sorted.
pub fn marshal_value(v: &Value) -> String {
    marshal(&Sorted(v))
}

/// `json.MarshalIndent(v, "", "  ")` of a `Value`, with object keys sorted.
pub fn marshal_value_indent(v: &Value) -> String {
    marshal_indent(&Sorted(v))
}

/// Serializes a `Value` with every object's keys in Go's (byte) order.
pub struct Sorted<'a>(pub &'a Value);

impl Serialize for Sorted<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Array(a) => {
                let mut seq = s.serialize_seq(Some(a.len()))?;
                for x in a {
                    seq.serialize_element(&Sorted(x))?;
                }
                seq.end()
            }
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                let mut map = s.serialize_map(Some(keys.len()))?;
                for k in keys {
                    map.serialize_entry(k, &Sorted(&m[k]))?;
                }
                map.end()
            }
            other => other.serialize(s),
        }
    }
}

/// Wraps a serde_json formatter with Go's escaping and float rules.
struct GoFormatter<F>(F);

impl<F: Formatter> Formatter for GoFormatter<F> {
    fn write_string_fragment<W: ?Sized + Write>(&mut self, w: &mut W, frag: &str) -> io::Result<()> {
        let mut start = 0;
        for (i, c) in frag.char_indices() {
            let esc: &[u8] = match c {
                '<' => b"\\u003c",
                '>' => b"\\u003e",
                '&' => b"\\u0026",
                '\u{2028}' => b"\\u2028",
                '\u{2029}' => b"\\u2029",
                _ => continue,
            };
            w.write_all(frag[start..i].as_bytes())?;
            w.write_all(esc)?;
            start = i + c.len_utf8();
        }
        w.write_all(frag[start..].as_bytes())
    }

    fn write_char_escape<W: ?Sized + Write>(&mut self, w: &mut W, e: CharEscape) -> io::Result<()> {
        // Go never escapes '/', and writes other controls as \u00xx.
        match e {
            CharEscape::Solidus => w.write_all(b"/"),
            other => CompactFormatter.write_char_escape(w, other),
        }
    }

    fn write_f64<W: ?Sized + Write>(&mut self, w: &mut W, f: f64) -> io::Result<()> {
        w.write_all(go_float(f).as_bytes())
    }

    fn write_f32<W: ?Sized + Write>(&mut self, w: &mut W, f: f32) -> io::Result<()> {
        w.write_all(go_float(f as f64).as_bytes())
    }

    // Delegate structure to the inner formatter (compact or pretty).
    fn begin_array<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.begin_array(w)
    }
    fn end_array<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_array(w)
    }
    fn begin_array_value<W: ?Sized + Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        self.0.begin_array_value(w, first)
    }
    fn end_array_value<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_array_value(w)
    }
    fn begin_object<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.begin_object(w)
    }
    fn end_object<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_object(w)
    }
    fn begin_object_key<W: ?Sized + Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        self.0.begin_object_key(w, first)
    }
    fn end_object_key<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_object_key(w)
    }
    fn begin_object_value<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.begin_object_value(w)
    }
    fn end_object_value<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_object_value(w)
    }
}

/// Go's float64 encoding in encoding/json.
pub fn go_float(f: f64) -> String {
    let abs = f.abs();
    if abs != 0.0 && (abs < 1e-6 || abs >= 1e21) {
        // Rust: "1.5e-7" / "1e21"; Go: "1.5e-07" cleaned to "1.5e-7" / "1e+21".
        let s = format!("{:e}", f);
        match s.find('e') {
            Some(i) if !s[i + 1..].starts_with('-') => format!("{}e+{}", &s[..i], &s[i + 1..]),
            _ => s,
        }
    } else {
        format!("{}", f)
    }
}

/// Compacts raw JSON text, as Go does when it encodes a `json.RawMessage`,
/// escaping HTML characters inside strings.
pub fn compact_raw(raw: &str) -> String {
    match serde_json::from_str::<Box<serde_json::value::RawValue>>(raw) {
        Ok(_) => {}
        Err(_) => return raw.to_string(),
    }
    let mut out = String::with_capacity(raw.len());
    let mut in_str = false;
    let mut esc = false;
    for c in raw.chars() {
        if in_str {
            if esc {
                esc = false;
                out.push(c);
                continue;
            }
            match c {
                '\\' => {
                    esc = true;
                    out.push(c)
                }
                '"' => {
                    in_str = false;
                    out.push(c)
                }
                '<' => out.push_str("\\u003c"),
                '>' => out.push_str("\\u003e"),
                '&' => out.push_str("\\u0026"),
                '\u{2028}' => out.push_str("\\u2028"),
                '\u{2029}' => out.push_str("\\u2029"),
                _ => out.push(c),
            }
        } else if c == '"' {
            in_str = true;
            out.push(c);
        } else if !c.is_ascii_whitespace() {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_go_escaping_and_order() {
        let v = json!({"b": "<a & b>\u{2028}/", "a": [1, 1.5, 1e21, 1e-7, 0.0], "c": "\u{8}\u{c}\u{1}\n"});
        assert_eq!(
            marshal_value(&v),
            r#"{"a":[1,1.5,1e+21,1e-7,0],"b":"\u003ca \u0026 b\u003e\u2028/","c":"\b\f\u0001\n"}"#
        );
    }

    #[test]
    fn indents_like_go() {
        let v = json!({"x": {}, "y": [], "z": [1, {"k": "v"}]});
        assert_eq!(
            marshal_value_indent(&v),
            "{\n  \"x\": {},\n  \"y\": [],\n  \"z\": [\n    1,\n    {\n      \"k\": \"v\"\n    }\n  ]\n}"
        );
    }

    #[test]
    fn compacts_raw_messages() {
        assert_eq!(compact_raw(" { \"a\" : \"x y<\" , \"b\":[1, 2] } "), r#"{"a":"x y\u003c","b":[1,2]}"#);
    }
}
