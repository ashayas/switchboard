//! Go `encoding/json` compatibility helpers.
//!
//! [`marshal`] produces the same bytes as Go's `json.Marshal` for the types in this crate:
//! struct fields in declaration order, `<`, `>`, `&`, U+2028 and U+2029 escaped as `<` …,
//! floats formatted like `strconv.AppendFloat(f, 'f'|'e', -1, 64)` with Go's exponent clean-up,
//! `[]byte` as standard padded base64, and map keys sorted. The serde helper modules below mirror
//! Go's `omitempty` and nil-slice (`null`) behaviour.

use std::io;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;
use serde_json::Value;

/// serde_json formatter that writes strings and floats the way Go does.
#[derive(Clone, Copy, Default)]
pub struct GoFormatter;

impl serde_json::ser::Formatter for GoFormatter {
    fn write_f64<W: ?Sized + io::Write>(&mut self, w: &mut W, v: f64) -> io::Result<()> {
        w.write_all(go_float(v).as_bytes())
    }

    fn write_f32<W: ?Sized + io::Write>(&mut self, w: &mut W, v: f32) -> io::Result<()> {
        w.write_all(go_float(v as f64).as_bytes())
    }

    fn write_string_fragment<W: ?Sized + io::Write>(
        &mut self,
        w: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        let mut start = 0;
        for (i, c) in fragment.char_indices() {
            let esc = match c {
                '<' => "\\u003c",
                '>' => "\\u003e",
                '&' => "\\u0026",
                '\u{2028}' => "\\u2028",
                '\u{2029}' => "\\u2029",
                _ => continue,
            };
            w.write_all(fragment[start..i].as_bytes())?;
            w.write_all(esc.as_bytes())?;
            start = i + c.len_utf8();
        }
        w.write_all(fragment[start..].as_bytes())
    }
}

/// Go `json.Marshal`. Errors only for values Go also refuses (NaN/Inf floats).
pub fn marshal<T: Serialize + ?Sized>(v: &T) -> Result<Vec<u8>, serde_json::Error> {
    let mut out = Vec::with_capacity(128);
    let mut ser = serde_json::Serializer::with_formatter(&mut out, GoFormatter);
    v.serialize(&mut ser)?;
    Ok(out)
}

/// [`marshal`] into a boxed [`RawValue`] (Go `json.RawMessage`).
pub fn marshal_raw<T: Serialize + ?Sized>(v: &T) -> Box<RawValue> {
    let b = marshal(v).unwrap_or_else(|_| b"null".to_vec());
    raw_from_bytes(b)
}

/// Wrap already-encoded JSON bytes as a [`RawValue`].
pub fn raw_from_bytes(b: Vec<u8>) -> Box<RawValue> {
    let s = String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into());
    RawValue::from_string(s).unwrap_or_else(|_| RawValue::from_string("null".into()).unwrap())
}

/// Go `json.Unmarshal` into a fresh value: `null` leaves the zero value, like Go.
pub fn unmarshal<T: for<'de> Deserialize<'de> + Default>(raw: &str) -> Result<T, serde_json::Error> {
    if raw.trim() == "null" {
        return Ok(T::default());
    }
    serde_json::from_str(raw)
}

/// Go float formatting used by `encoding/json` for float64.
pub fn go_float(f: f64) -> String {
    if f.is_nan() || f.is_infinite() {
        // Go refuses these; serde_json would write null. Keep the bytes Go would never send.
        return "null".into();
    }
    let abs = f.abs();
    if abs != 0.0 && !(1e-6..1e21).contains(&abs) {
        // 'e' format: shortest digits, exponent with sign and at least two digits,
        // then Go turns e-07 into e-7.
        let s = format!("{:e}", f);
        let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
        let exp: i32 = exp.parse().unwrap_or(0);
        if exp < 0 {
            format!("{}e-{}", mant, -exp)
        } else {
            format!("{}e+{:02}", mant, exp)
        }
    } else {
        // Display for f64 is the shortest round-trip form and never uses an exponent.
        format!("{}", f)
    }
}

/// Go `strconv.Quote` (used by `%q` in error messages).
pub fn go_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{7}' => out.push_str("\\a"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{b}' => out.push_str("\\v"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c if c.is_control() => {
                if (c as u32) < 0x10000 {
                    out.push_str(&format!("\\u{:04x}", c as u32))
                } else {
                    out.push_str(&format!("\\U{:08x}", c as u32))
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Serializes a [`Value`] the way Go re-encodes an `any` it decoded: object keys sorted,
/// every number written as a float64.
pub struct GoAny<'a>(pub &'a Value);

impl Serialize for GoAny<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Value::Null => s.serialize_unit(),
            Value::Bool(b) => s.serialize_bool(*b),
            Value::Number(n) => s.serialize_f64(n.as_f64().unwrap_or(0.0)),
            Value::String(v) => s.serialize_str(v),
            Value::Array(a) => {
                let mut seq = s.serialize_seq(Some(a.len()))?;
                for e in a {
                    seq.serialize_element(&GoAny(e))?;
                }
                seq.end()
            }
            Value::Object(o) => {
                let mut keys: Vec<&String> = o.keys().collect();
                keys.sort();
                let mut m = s.serialize_map(Some(keys.len()))?;
                for k in keys {
                    m.serialize_entry(k, &GoAny(&o[k]))?;
                }
                m.end()
            }
        }
    }
}

fn decode_b64<E: serde::de::Error>(s: &str) -> Result<Vec<u8>, E> {
    if s.is_empty() {
        return Ok(Vec::new());
    }
    // Go's base64 decoder skips \r and \n.
    let clean: String;
    let src = if s.contains(['\r', '\n']) {
        clean = s.chars().filter(|c| *c != '\r' && *c != '\n').collect();
        clean.as_str()
    } else {
        s
    };
    STANDARD.decode(src.as_bytes()).map_err(E::custom)
}

/// `[]byte` with `omitempty`: pair with `skip_serializing_if = "Vec::is_empty"`.
/// Always writes a base64 string; reads a string or `null`.
pub mod b64 {
    use super::*;

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let o: Option<String> = Option::deserialize(d)?;
        match o {
            None => Ok(Vec::new()),
            Some(s) => decode_b64(&s),
        }
    }
}

/// `[]byte` without `omitempty` that Go usually holds as nil when empty: empty writes `null`.
pub mod b64_nil {
    use super::*;

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        if v.is_empty() {
            s.serialize_none()
        } else {
            s.serialize_str(&STANDARD.encode(v))
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        super::b64::deserialize(d)
    }
}

/// `[]string` (or any slice) without `omitempty` that Go holds as nil when empty: empty writes `null`.
pub mod nil_vec {
    use super::*;

    pub fn serialize<S: Serializer, T: Serialize>(v: &[T], s: S) -> Result<S::Ok, S::Error> {
        if v.is_empty() {
            s.serialize_none()
        } else {
            v.serialize(s)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
        d: D,
    ) -> Result<Vec<T>, D::Error> {
        Ok(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default())
    }
}

/// A slice that reads `null` as empty (Go decodes `null` into a nil slice).
pub mod null_vec {
    use super::*;

    pub fn deserialize<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
        d: D,
    ) -> Result<Vec<T>, D::Error> {
        Ok(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default())
    }
}

/// A string that reads `null` as empty.
pub mod null_string {
    use super::*;

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
    }
}

/// `time.Duration` as int64 nanoseconds.
pub mod duration_ns {
    use super::*;

    pub fn serialize<S: Serializer>(v: &Duration, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_i64(i64::try_from(v.as_nanos()).unwrap_or(i64::MAX))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        let ns: Option<i64> = Option::deserialize(d)?;
        Ok(Duration::from_nanos(ns.unwrap_or(0).max(0) as u64))
    }
}

/// `json.RawMessage` field: keeps `null` as `Some("null")` like Go, missing stays `None`.
pub mod raw_opt {
    use super::*;

    pub fn serialize<S: Serializer>(v: &Option<Box<RawValue>>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(r) => r.serialize(s),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Box<RawValue>>, D::Error> {
        Box::<RawValue>::deserialize(d).map(Some)
    }
}

pub fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

pub fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

pub fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

pub fn is_false(v: &bool) -> bool {
    !*v
}

pub fn is_zero_duration(v: &Duration) -> bool {
    v.is_zero()
}

/// Go `time.Time` on the wire: RFC 3339 with nanoseconds (trailing zeros trimmed) in the
/// machine's local zone, `Z` for a zero offset. Go's zero time is `0001-01-01T00:00:00Z`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GoTime {
    /// Seconds since the Unix epoch (may be negative).
    pub unix: i64,
    pub nanos: u32,
    /// Zone offset in seconds used when formatting.
    pub offset: i32,
}

/// Seconds between 0001-01-01 and 1970-01-01.
const ZERO_UNIX: i64 = -62_135_596_800;

impl Default for GoTime {
    fn default() -> Self {
        GoTime {
            unix: ZERO_UNIX,
            nanos: 0,
            offset: 0,
        }
    }
}

impl GoTime {
    pub fn now() -> Self {
        Self::from_system(SystemTime::now())
    }

    pub fn is_zero(&self) -> bool {
        self.unix == ZERO_UNIX && self.nanos == 0
    }

    /// A time shown in the local zone, like Go's `time.Now()` / `ModTime()`.
    pub fn from_system(t: SystemTime) -> Self {
        let (unix, nanos) = match t.duration_since(UNIX_EPOCH) {
            Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
            Err(e) => {
                let d = e.duration();
                let mut s = -(d.as_secs() as i64);
                let mut n = d.subsec_nanos();
                if n > 0 {
                    s -= 1;
                    n = 1_000_000_000 - n;
                }
                (s, n)
            }
        };
        GoTime {
            unix,
            nanos,
            offset: local_offset(unix),
        }
    }

    pub fn with_offset(mut self, offset: i32) -> Self {
        self.offset = offset;
        self
    }

    pub fn to_system(&self) -> SystemTime {
        if self.unix >= 0 {
            UNIX_EPOCH + Duration::new(self.unix as u64, self.nanos)
        } else {
            UNIX_EPOCH - Duration::from_secs((-self.unix) as u64) + Duration::from_nanos(self.nanos as u64)
        }
    }

    /// `time.RFC3339Nano` formatting.
    pub fn format(&self) -> String {
        let odt = match time::OffsetDateTime::from_unix_timestamp(self.unix) {
            Ok(t) => t,
            Err(_) => return "0001-01-01T00:00:00Z".into(),
        };
        let off = time::UtcOffset::from_whole_seconds(self.offset).unwrap_or(time::UtcOffset::UTC);
        let t = odt.to_offset(off);
        let mut s = format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            t.year(),
            u8::from(t.month()),
            t.day(),
            t.hour(),
            t.minute(),
            t.second()
        );
        if self.nanos != 0 {
            let frac = format!("{:09}", self.nanos);
            s.push('.');
            s.push_str(frac.trim_end_matches('0'));
        }
        if self.offset == 0 {
            s.push('Z');
        } else {
            let sign = if self.offset < 0 { '-' } else { '+' };
            let a = self.offset.unsigned_abs();
            s.push_str(&format!("{}{:02}:{:02}", sign, a / 3600, (a % 3600) / 60));
        }
        s
    }

    pub fn parse(s: &str) -> Option<Self> {
        let t = time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()?;
        Some(GoTime {
            unix: t.unix_timestamp(),
            nanos: t.nanosecond(),
            offset: t.offset().whole_seconds(),
        })
    }
}

impl Serialize for GoTime {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.format())
    }
}

impl<'de> Deserialize<'de> for GoTime {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let o: Option<String> = Option::deserialize(d)?;
        match o {
            None => Ok(GoTime::default()),
            Some(s) => GoTime::parse(&s)
                .ok_or_else(|| serde::de::Error::custom(format!("parsing time {}", go_quote(&s)))),
        }
    }
}

/// The local zone offset (seconds east of UTC) at the given instant.
#[cfg(unix)]
#[allow(deprecated)]
pub fn local_offset(unix: i64) -> i32 {
    let t: libc::time_t = unix as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::localtime_r(&t, &mut tm) };
    if r.is_null() {
        0
    } else {
        tm.tm_gmtoff as i32
    }
}

#[cfg(not(unix))]
pub fn local_offset(_unix: i64) -> i32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_float_matches_strconv() {
        let cases = [
            (0.0, "0"),
            (1.0, "1"),
            (1.5, "1.5"),
            (1e20, "100000000000000000000"),
            (1e21, "1e+21"),
            (1.5e-7, "1.5e-7"),
            (0.000001, "0.000001"),
            (123456789.125, "123456789.125"),
            (1e-10, "1e-10"),
            (-2.5e30, "-2.5e+30"),
        ];
        for (f, want) in cases {
            assert_eq!(go_float(f), want, "{f}");
        }
    }

    #[test]
    fn html_and_controls_escape_like_go() {
        let b = marshal(&"a<b>&c\u{8}\u{c}\u{1}\u{2028}\u{2029}\u{7f} é").unwrap();
        assert_eq!(
            String::from_utf8(b).unwrap(),
            "\"a\\u003cb\\u003e\\u0026c\\b\\f\\u0001\\u2028\\u2029\u{7f} é\""
        );
    }

    #[test]
    fn go_time_formats_rfc3339_nano() {
        let t = GoTime { unix: 1_797_501_845, nanos: 120_000_000, offset: 3600 };
        assert_eq!(t.format(), "2026-12-17T11:04:05.12+01:00");
        assert_eq!(GoTime::parse(&t.format()), Some(t));
        assert_eq!(GoTime::default().format(), "0001-01-01T00:00:00Z");
        assert!(GoTime::parse("0001-01-01T00:00:00Z").unwrap().is_zero());
    }

    #[test]
    fn go_quote_escapes() {
        assert_eq!(go_quote("Git"), "\"Git\"");
        assert_eq!(go_quote("a\"b\\\n\u{1}"), "\"a\\\"b\\\\\\n\\x01\"");
    }
}
