//! Helpers to read and write JSON the way Go's `encoding/json` does.
//!
//! * [`marshal`] / [`marshal_indent`]: byte-compatible with `json.Marshal` /
//!   `json.MarshalIndent(v, "", "  ")` for our types: `<`, `>`, `&`, U+2028, U+2029
//!   are escaped as `<` etc., floats use Go's formatting (`3` not `3.0`,
//!   `1e+21`, `1e-7`). Maps must be `BTreeMap` so keys come out sorted, as in Go.
//! * [`null_default`]: Go decodes `null` into a slice/map/struct as "leave it zero";
//!   serde would fail. Use on every non-`Option` collection field that Go writes
//!   without `omitempty` (a nil slice marshals as `null`).
//! * [`nil_vec`] / [`nil_map`]: serialize an empty collection as `null`, matching a Go
//!   nil slice/map written without `omitempty`.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::ser::{CharEscape, Formatter, PrettyFormatter};
use std::io;

fn go_float(f: f64) -> String {
    if f == 0.0 {
        return if f.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let a = f.abs();
    if (1e-6..1e21).contains(&a) {
        // Rust's Display gives the shortest round-trip digits without an exponent,
        // the same as Go's strconv.FormatFloat(f, 'f', -1, 64).
        return format!("{f}");
    }
    // Go's encoding/json: strconv 'e' format, then "e-09" is cleaned to "e-9";
    // positive exponents keep their sign ("1e+21").
    let s = format!("{f:e}");
    let (mant, exp) = s.split_once('e').unwrap();
    match exp.strip_prefix('-') {
        Some(d) => format!("{mant}e-{d}"),
        None => format!("{mant}e+{exp}"),
    }
}

fn write_go_str<W: ?Sized + io::Write>(w: &mut W, frag: &str) -> io::Result<()> {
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

fn write_go_escape<W: ?Sized + io::Write>(w: &mut W, e: CharEscape) -> io::Result<()> {
    // Go writes \b and \f as \u0008 / \u000c, everything else like serde_json.
    let s: &[u8] = match e {
        CharEscape::Quote => b"\\\"",
        CharEscape::ReverseSolidus => b"\\\\",
        CharEscape::LineFeed => b"\\n",
        CharEscape::CarriageReturn => b"\\r",
        CharEscape::Tab => b"\\t",
        CharEscape::Backspace => b"\\u0008",
        CharEscape::FormFeed => b"\\u000c",
        CharEscape::AsciiControl(b) => {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let buf = [b'\\', b'u', b'0', b'0', HEX[(b >> 4) as usize], HEX[(b & 0xf) as usize]];
            return w.write_all(&buf);
        }
        // serde_json may add variants; fall back to the \u form.
        #[allow(unreachable_patterns)]
        _ => b"",
    };
    w.write_all(s)
}

macro_rules! go_formatter_body {
    () => {
        fn write_f64<W: ?Sized + io::Write>(&mut self, w: &mut W, v: f64) -> io::Result<()> {
            w.write_all(go_float(v).as_bytes())
        }
        fn write_f32<W: ?Sized + io::Write>(&mut self, w: &mut W, v: f32) -> io::Result<()> {
            w.write_all(go_float(v as f64).as_bytes())
        }
        fn write_string_fragment<W: ?Sized + io::Write>(&mut self, w: &mut W, frag: &str) -> io::Result<()> {
            write_go_str(w, frag)
        }
        fn write_char_escape<W: ?Sized + io::Write>(&mut self, w: &mut W, e: CharEscape) -> io::Result<()> {
            write_go_escape(w, e)
        }
    };
}

/// Compact Go formatter.
pub struct GoCompact;
impl Formatter for GoCompact {
    go_formatter_body!();
}

/// Indented Go formatter (`MarshalIndent(v, "", indent)`).
pub struct GoPretty<'a>(PrettyFormatter<'a>);
impl Formatter for GoPretty<'_> {
    go_formatter_body!();
    fn begin_array<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.begin_array(w)
    }
    fn end_array<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_array(w)
    }
    fn begin_array_value<W: ?Sized + io::Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        self.0.begin_array_value(w, first)
    }
    fn end_array_value<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_array_value(w)
    }
    fn begin_object<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.begin_object(w)
    }
    fn end_object<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_object(w)
    }
    fn begin_object_key<W: ?Sized + io::Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        self.0.begin_object_key(w, first)
    }
    fn begin_object_value<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.begin_object_value(w)
    }
    fn end_object_value<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_object_value(w)
    }
}

/// `json.Marshal(v)`.
pub fn marshal<T: Serialize + ?Sized>(v: &T) -> serde_json::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, GoCompact);
    v.serialize(&mut ser)?;
    Ok(out)
}

/// `json.MarshalIndent(v, "", indent)`.
pub fn marshal_indent<T: Serialize + ?Sized>(v: &T, indent: &str) -> serde_json::Result<Vec<u8>> {
    let mut out = Vec::new();
    let f = GoPretty(PrettyFormatter::with_indent(indent.as_bytes()));
    let mut ser = serde_json::Serializer::with_formatter(&mut out, f);
    v.serialize(&mut ser)?;
    Ok(out)
}

/// Deserialize `null` as `T::default()` (Go leaves the field zero).
pub fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// Serialize an empty Vec as `null` (Go nil slice without omitempty).
pub fn nil_vec<S: Serializer, T: Serialize>(v: &Vec<T>, s: S) -> Result<S::Ok, S::Error> {
    if v.is_empty() {
        s.serialize_none()
    } else {
        v.serialize(s)
    }
}

/// Serialize an empty map as `null` (Go nil map without omitempty).
pub fn nil_map<S: Serializer, K: Serialize, V: Serialize>(
    v: &std::collections::BTreeMap<K, V>,
    s: S,
) -> Result<S::Ok, S::Error> {
    if v.is_empty() {
        s.serialize_none()
    } else {
        v.serialize(s)
    }
}

/// `omitempty` predicates.
pub fn is_false(b: &bool) -> bool {
    !*b
}
pub fn is_zero_i64(n: &i64) -> bool {
    *n == 0
}
pub fn is_zero_int(n: &i32) -> bool {
    *n == 0
}
pub fn is_zero_f64(n: &f64) -> bool {
    *n == 0.0
}

/// Base64 for Go `[]byte` fields (std encoding, nil → null).
pub mod bytes {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &Vec<u8>, s: S) -> Result<S::Ok, S::Error> {
        if v.is_empty() {
            return s.serialize_none();
        }
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(v))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s: Option<String> = Option::deserialize(d)?;
        match s {
            None => Ok(Vec::new()),
            Some(s) => base64::engine::general_purpose::STANDARD.decode(s).map_err(serde::de::Error::custom),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_like_go() {
        assert_eq!(go_float(3.0), "3");
        assert_eq!(go_float(0.1), "0.1");
        assert_eq!(go_float(1e21), "1e+21");
        assert_eq!(go_float(1e-7), "1e-7");
        assert_eq!(go_float(1.5e-7), "1.5e-7");
        assert_eq!(go_float(123456.789), "123456.789");
    }

    #[test]
    fn html_escape_like_go() {
        let b = marshal(&"a<b>&c\u{2028}\u{8}").unwrap();
        let want = ["\"a", "\\u003cb", "\\u003e", "\\u0026c", "\\u2028", "\\u0008\""].concat();
        assert_eq!(String::from_utf8(b).unwrap(), want);
    }
}
