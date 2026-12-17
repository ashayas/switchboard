//! Small helpers the Go drivers share with the rest of the root package.
//! Ports of agent.go/view.go/browser_outline.go/host/redact.go helpers; they
//! move to (or are replaced by) sb-core's once it publishes them.

use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{Map, Value};

static TEST_CMD: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\b(test|tests|pytest|jest|vitest|mocha|rspec|spec|go vet|lint|eslint|tsc|mypy|cargo check|cargo clippy|make check|ruff|golangci)\b").unwrap()
});

static SECRETS: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"sk-ant-[A-Za-z0-9_-]+|(?i)bearer\s+[A-Za-z0-9._~+/=-]+|/mcp/[A-Za-z0-9]+").unwrap()
});

/// agent.go commandStation.
pub fn command_station(cmd: &str) -> &'static str {
    if TEST_CMD.is_match(cmd) {
        "Test"
    } else {
        "Run"
    }
}

/// agent.go shortPath.
pub fn short_path(p: &str) -> String {
    let mut p = p.to_string();
    if let Some(home) = std::env::var_os("HOME").map(|h| h.to_string_lossy().into_owned()) {
        if !home.is_empty() && p.starts_with(&home) {
            p = format!("~{}", &p[home.len()..]);
        }
    }
    let sep = std::path::MAIN_SEPARATOR_STR;
    let parts: Vec<&str> = p.split(sep).collect();
    if parts.len() > 4 {
        return format!("…{sep}{}", parts[parts.len() - 3..].join(sep));
    }
    p
}

/// agent.go oneLine.
pub fn one_line(s: &str) -> String {
    let mut s = s.trim().to_string();
    if let Some(i) = s.find('\n') {
        s = format!("{} …", &s[..i]);
    }
    let n = s.chars().count();
    if n > 160 {
        s = s.chars().take(160).collect::<String>() + "…";
    }
    s
}

/// view.go clip.
pub fn clip(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > n {
        return s.chars().take(n.saturating_sub(1).max(1)).collect::<String>() + "…";
    }
    s
}

/// browser_outline.go clipRunes.
pub fn clip_runes(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    s.chars().take(n).collect::<String>() + "..."
}

/// host.Redact.
pub fn redact(s: &str) -> String {
    SECRETS.replace_all(s, "[hidden]").into_owned()
}

/// agent.go newID: a random version 4 UUID.
pub fn new_id() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::getrandom(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = |r: &[u8]| r.iter().map(|x| format!("{x:02x}")).collect::<String>();
    format!("{}-{}-{}-{}-{}", h(&b[0..4]), h(&b[4..6]), h(&b[6..8]), h(&b[8..10]), h(&b[10..]))
}

// Lenient accessors with Go's `v, _ := m[k].(T)` semantics.

pub(crate) static NULL: Value = Value::Null;

/// `m[k].(string)`, or "" when missing or not a string.
pub fn vstr<'a>(m: &'a Value, k: &str) -> &'a str {
    m.get(k).and_then(Value::as_str).unwrap_or("")
}

/// `m[k].(bool)`, or false.
pub fn vbool(m: &Value, k: &str) -> bool {
    m.get(k).and_then(Value::as_bool).unwrap_or(false)
}

/// `m[k].(map[string]any)`, or Null (which reads as an empty map).
pub fn vobj<'a>(m: &'a Value, k: &str) -> &'a Value {
    match m.get(k) {
        Some(v @ Value::Object(_)) => v,
        _ => &NULL,
    }
}

/// `m[k].([]any)`, or an empty slice.
pub fn varr<'a>(m: &'a Value, k: &str) -> &'a [Value] {
    m.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

/// `m[k].(float64)`.
pub fn vf64(m: &Value, k: &str) -> Option<f64> {
    m.get(k).and_then(Value::as_f64)
}

/// The object map of v, or an empty map when v is not an object.
pub fn as_map(v: &Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

/// Go `m[k] == "lit"` on an `any`.
pub fn is(m: &Value, k: &str, lit: &str) -> bool {
    m.get(k).and_then(Value::as_str) == Some(lit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_cuts_at_newline_and_160_runes() {
        assert_eq!(one_line("  a\nb "), "a …");
        let long = "é".repeat(200);
        assert_eq!(one_line(&long).chars().count(), 161);
    }

    #[test]
    fn clip_collapses_space() {
        assert_eq!(clip("a  b\nc", 10), "a b c");
        assert_eq!(clip("abcdef", 4), "abc…");
    }

    #[test]
    fn redact_hides_keys_and_mcp_paths() {
        assert_eq!(redact("key sk-ant-abc_1 at /mcp/XyZ9 Bearer t.o"), "key [hidden] at [hidden] [hidden]");
    }

    #[test]
    fn new_id_is_uuid_v4() {
        let id = new_id();
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
    }

    #[test]
    fn station_reads_tests() {
        assert_eq!(command_station("go test ./..."), "Test");
        assert_eq!(command_station("ls"), "Run");
    }
}
