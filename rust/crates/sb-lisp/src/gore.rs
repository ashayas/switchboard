//! Go `regexp` iteration semantics on top of the `regex` crate.
//!
//! Go and Rust agree on leftmost-first matching and on `$name` expansion, but
//! differ on how empty matches are iterated; these helpers copy Go's loops.

use regex::{Captures, Regex};

fn width_at(s: &str, pos: usize) -> usize {
    s[pos..].chars().next().map_or(0, char::len_utf8)
}

/// Go's `FindAllStringSubmatch(s, n)` (n < 0 means all).
pub(crate) fn find_all<'s>(re: &Regex, s: &'s str, n: i64) -> Vec<Captures<'s>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut prev_end: Option<usize> = None;
    while (n < 0 || (out.len() as i64) < n) && pos <= s.len() {
        let caps = match re.captures_at(s, pos) {
            Some(c) => c,
            None => break,
        };
        let m = caps.get(0).expect("group 0 always matches");
        let mut accept = true;
        if m.end() == pos {
            if Some(m.start()) == prev_end {
                accept = false;
            }
            pos += if pos < s.len() { width_at(s, pos) } else { 1 };
        } else {
            pos = m.end();
        }
        prev_end = Some(m.end());
        if accept {
            out.push(caps);
        }
    }
    out
}

/// Go's submatch strings: groups that did not take part become "".
pub(crate) fn groups(c: &Captures<'_>) -> Vec<String> {
    c.iter().map(|g| g.map_or_else(String::new, |m| m.as_str().to_string())).collect()
}

/// Go's `Regexp.Split(s, -1)`.
pub(crate) fn split(re: &Regex, s: &str) -> Vec<String> {
    if !re.as_str().is_empty() && s.is_empty() {
        return vec![String::new()];
    }
    let mut out = Vec::new();
    let (mut beg, mut end) = (0usize, 0usize);
    for c in find_all(re, s, -1) {
        let m = c.get(0).expect("group 0 always matches");
        end = m.start();
        if m.end() != 0 {
            out.push(s[beg..end].to_string());
        }
        beg = m.end();
    }
    if end != s.len() {
        out.push(s[beg..].to_string());
    }
    out
}

/// Go's `Regexp.ReplaceAllString`.
pub(crate) fn replace_all(re: &Regex, s: &str, repl: &str) -> String {
    let mut buf = String::with_capacity(s.len());
    let mut last = 0usize;
    let mut sp = 0usize;
    while sp <= s.len() {
        let caps = match re.captures_at(s, sp) {
            Some(c) => c,
            None => break,
        };
        let m = caps.get(0).expect("group 0 always matches");
        buf.push_str(&s[last..m.start()]);
        if m.end() > last || m.start() == 0 {
            caps.expand(repl, &mut buf);
        }
        last = m.end();
        let width = width_at(s, sp);
        if sp + width > m.end() {
            sp += width;
        } else if sp + 1 > m.end() {
            sp += 1;
        } else {
            sp = m.end();
        }
    }
    buf.push_str(&s[last..]);
    buf
}
