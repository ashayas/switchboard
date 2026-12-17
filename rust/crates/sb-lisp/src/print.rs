//! Printing (port of `lisp/print.go`).

use std::fmt::Write;

use crate::value::Value;

/// Go's `Str`: strings print raw, nil prints as "", everything else as [`pr`].
pub fn str_val(v: &Value) -> String {
    match v {
        Value::Nil => String::new(),
        Value::Str(s) => s.to_string(),
        _ => pr(v),
    }
}

/// Go's `Pr`: the readable representation.
pub fn pr(v: &Value) -> String {
    let mut b = String::new();
    pr_into(&mut b, v);
    b
}

fn pr_into(b: &mut String, v: &Value) {
    stacker::maybe_grow(32 * 1024, 1024 * 1024, || pr_inner(b, v))
}

fn pr_inner(b: &mut String, v: &Value) {
    match v {
        Value::Nil => b.push_str("nil"),
        Value::Bool(x) => b.push_str(if *x { "true" } else { "false" }),
        Value::Int(i) => {
            let _ = write!(b, "{i}");
        }
        Value::Float(f) => b.push_str(&format_float(*f)),
        Value::Str(s) => go_quote_into(b, s),
        Value::Keyword(k) => {
            b.push(':');
            b.push_str(&k.0);
        }
        Value::Symbol(s) => b.push_str(&s.name),
        Value::List(l) => pr_seq(b, "(", ")", &l.items),
        Value::Vector(x) => pr_seq(b, "[", "]", x),
        Value::Set(s) => pr_seq(b, "#{", "}", s.items()),
        Value::Map(m) => {
            b.push('{');
            for (i, (k, val)) in m.iter().enumerate() {
                if i > 0 {
                    b.push_str(", ");
                }
                pr_into(b, k);
                b.push(' ');
                pr_into(b, val);
            }
            b.push('}');
        }
        Value::MapLit(l) => pr_seq(b, "{", "}", &l.items),
        Value::SetLit(l) => pr_seq(b, "#{", "}", &l.items),
        Value::Fn(f) => {
            let name = f.name();
            if name.is_empty() {
                b.push_str("#<fn>");
            } else {
                let _ = write!(b, "#<fn {name}>");
            }
        }
        Value::Builtin(f) => {
            let _ = write!(b, "#<fn {}>", f.name);
        }
        Value::Regex(r) => {
            let _ = write!(b, "#\"{}\"", r.as_str());
        }
        Value::Atom(a) => {
            b.push_str("#<atom ");
            pr_into(b, &a.get());
            b.push('>');
        }
        Value::Native(n) => match n.display() {
            Some(s) => b.push_str(&s),
            None => {
                let _ = write!(b, "#<{}>", n.type_name());
            }
        },
    }
}

fn pr_seq(b: &mut String, open: &str, close: &str, items: &[Value]) {
    b.push_str(open);
    for (i, it) in items.iter().enumerate() {
        if i > 0 {
            b.push(' ');
        }
        pr_into(b, it);
    }
    b.push_str(close);
}

/// Go's `strconv.FormatFloat(x, 'f', -1, 64)` plus the `.0` suffix rule.
pub(crate) fn format_float(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "+Inf".into() } else { "-Inf".into() };
    }
    let mut s = format!("{x}");
    if !s.contains(['.', 'e', 'E', 'n', 'N']) {
        s.push_str(".0");
    }
    s
}

/// Go's `strconv.Quote`.
pub fn go_quote(s: &str) -> String {
    let mut b = String::with_capacity(s.len() + 2);
    go_quote_into(&mut b, s);
    b
}

fn go_quote_into(b: &mut String, s: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    b.push('"');
    for r in s.chars() {
        if r == '"' || r == '\\' {
            b.push('\\');
            b.push(r);
            continue;
        }
        if is_print(r) {
            b.push(r);
            continue;
        }
        match r {
            '\x07' => b.push_str("\\a"),
            '\x08' => b.push_str("\\b"),
            '\x0c' => b.push_str("\\f"),
            '\n' => b.push_str("\\n"),
            '\r' => b.push_str("\\r"),
            '\t' => b.push_str("\\t"),
            '\x0b' => b.push_str("\\v"),
            _ => {
                let c = r as u32;
                if c < 0x20 || c == 0x7f {
                    b.push_str("\\x");
                    b.push(HEX[(c >> 4) as usize] as char);
                    b.push(HEX[(c & 0xf) as usize] as char);
                } else if c < 0x10000 {
                    b.push_str("\\u");
                    for sh in [12, 8, 4, 0] {
                        b.push(HEX[((c >> sh) & 0xf) as usize] as char);
                    }
                } else {
                    b.push_str("\\U");
                    for sh in [28, 24, 20, 16, 12, 8, 4, 0] {
                        b.push(HEX[((c >> sh) & 0xf) as usize] as char);
                    }
                }
            }
        }
    }
    b.push('"');
}

/// An approximation of Go's `unicode.IsPrint` (exact for Latin-1; above that,
/// controls, non-ASCII spaces, format characters, private use and
/// noncharacters are treated as unprintable).
pub(crate) fn is_print(r: char) -> bool {
    let c = r as u32;
    if c <= 0xff {
        return (0x20..=0x7e).contains(&c) || ((0xa1..=0xff).contains(&c) && c != 0xad);
    }
    if r.is_control() || r.is_whitespace() {
        return false;
    }
    let unprintable: &[(u32, u32)] = &[
        (0x0600, 0x0605),
        (0x061c, 0x061c),
        (0x06dd, 0x06dd),
        (0x070f, 0x070f),
        (0x0890, 0x0891),
        (0x08e2, 0x08e2),
        (0x180e, 0x180e),
        (0x200b, 0x200f),
        (0x202a, 0x202e),
        (0x2060, 0x206f),
        (0xd800, 0xf8ff),
        (0xfdd0, 0xfdef),
        (0xfeff, 0xfeff),
        (0xfff9, 0xfffb),
        (0x110bd, 0x110bd),
        (0x110cd, 0x110cd),
        (0x13430, 0x1343f),
        (0x1bca0, 0x1bca3),
        (0x1d173, 0x1d17a),
        (0xe0000, 0xe007f),
        (0xf0000, 0x10ffff),
    ];
    if unprintable.iter().any(|&(lo, hi)| c >= lo && c <= hi) {
        return false;
    }
    (c & 0xfffe) != 0xfffe
}
