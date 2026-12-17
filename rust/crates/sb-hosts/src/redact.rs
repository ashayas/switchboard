//! Secret redaction (port of `host/redact.go`).
//!
//! Go uses the RE2 pattern
//! `sk-ant-[A-Za-z0-9_-]+|(?i)bearer\s+[A-Za-z0-9._~+/=-]+|/mcp/[A-Za-z0-9]+`.
//! The `(?i)` flag runs to the end of the pattern, so the `bearer` and `/mcp/` alternatives are
//! case-insensitive (with RE2's simple case folding: `ſ` folds to `s`, `K` (Kelvin) to `k`).
//! This crate has no regex dependency, so the matcher below implements exactly that pattern
//! with leftmost-first, greedy semantics.

const HIDDEN: &str = "[hidden]";

/// Go `host.Redact`: hides API keys, bearer tokens and tool-server paths.
pub fn redact(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut copied = 0;
    while i < s.len() {
        if let Some(end) = match_at(s, i) {
            out.push_str(&s[copied..i]);
            out.push_str(HIDDEN);
            i = end;
            copied = end;
            continue;
        }
        i += s[i..].chars().next().map_or(1, char::len_utf8);
    }
    out.push_str(&s[copied..]);
    out
}

fn match_at(s: &str, i: usize) -> Option<usize> {
    let rest = &s[i..];
    if let Some(after) = rest.strip_prefix("sk-ant-") {
        let n = span(after, |c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if n > 0 {
            return Some(i + 7 + n);
        }
    }
    if let Some(after) = fold_prefix(rest, "bearer") {
        let ws = span(after, |c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'));
        if ws > 0 {
            let n = span(&after[ws..], |c| {
                folded_alnum(c) || matches!(c, '.' | '_' | '~' | '+' | '/' | '=' | '-')
            });
            if n > 0 {
                return Some(s.len() - after.len() + ws + n);
            }
        }
    }
    if let Some(after) = fold_prefix(rest, "/mcp/") {
        let n = span(after, folded_alnum);
        if n > 0 {
            return Some(s.len() - after.len() + n);
        }
    }
    None
}

/// Byte length of the longest prefix of `s` whose chars all satisfy `f`.
fn span(s: &str, f: impl Fn(char) -> bool) -> usize {
    s.char_indices()
        .find(|&(_, c)| !f(c))
        .map_or(s.len(), |(i, _)| i)
}

/// ASCII letters and digits under RE2 case folding.
fn folded_alnum(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '\u{17F}' || c == '\u{212A}'
}

fn fold_eq(c: char, want: char) -> bool {
    c.eq_ignore_ascii_case(&want)
        || (want == 's' && c == '\u{17F}')
        || (want == 'k' && c == '\u{212A}')
}

/// Strips a case-insensitive (RE2 simple folding) ASCII prefix.
fn fold_prefix<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let mut it = s.char_indices();
    for want in prefix.chars() {
        let (_, c) = it.next()?;
        if !fold_eq(c, want) {
            return None;
        }
    }
    Some(it.next().map_or("", |(i, _)| &s[i..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    // redact_test.go
    #[test]
    fn redact_hides_tokens_and_tool_paths() {
        let input = "auth sk-ant-oat01-abc_DEF failed; Authorization: Bearer abc.def; GET http://127.0.0.1:5/mcp/0123abcd ok";
        let want = "auth [hidden] failed; Authorization: [hidden]; GET http://127.0.0.1:5[hidden] ok";
        assert_eq!(redact(input), want);
    }

    #[test]
    fn redact_follows_the_go_pattern_flags() {
        assert_eq!(
            redact("x /MCP/abc BEARER\tq sk-ANT-x /mcp/aKb ſ"),
            "x [hidden] [hidden] sk-ANT-x [hidden] ſ"
        );
        assert_eq!(redact("/mcp/\u{212A}ab"), "[hidden]");
        assert_eq!(redact("bearer  "), "bearer  ");
        assert_eq!(redact("sk-ant-"), "sk-ant-");
        assert_eq!(redact("üsk-ant-k1ü"), "ü[hidden]ü");
        assert_eq!(redact(""), "");
    }
}
