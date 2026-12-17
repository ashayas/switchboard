//! Small pure helpers ported from the Go package (`oneLine`, `clip`, `allowRate`,
//! `humanDuration`, Go duration parsing and printing, `keyHint`, `splitArgs` …).

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use sb_core::{Entry, EntryKind, Meta, Snapshot, State};
use sha2::{Digest, Sha256};

/// Go `here` (hosts.go): what this machine is called.
#[cfg(target_os = "macos")]
pub const HERE: &str = "this Mac";
#[cfg(target_os = "windows")]
pub const HERE: &str = "this PC";
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub const HERE: &str = "this computer";

/// Go `platform.ModLabel` / `platform.ShiftLabel`.
#[cfg(target_os = "macos")]
pub const MOD_LABEL: &str = "⌘";
#[cfg(target_os = "macos")]
pub const SHIFT_LABEL: &str = "⇧";
#[cfg(not(target_os = "macos"))]
pub const MOD_LABEL: &str = "Ctrl+";
#[cfg(not(target_os = "macos"))]
pub const SHIFT_LABEL: &str = "Shift+";

/// Go `oneLine`: the first line, trimmed, with " …" when there was more, at most 160 runes.
pub fn one_line(s: &str) -> String {
    let mut s = s.trim().to_string();
    if let Some(i) = s.find('\n') {
        s = format!("{} …", &s[..i]);
    }
    let r: Vec<char> = s.chars().collect();
    if r.len() > 160 {
        s = r[..160].iter().collect::<String>() + "…";
    }
    s
}

/// Go `clip` (view.go): collapse whitespace and cut to `n` runes with an ellipsis.
pub fn clip(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let r: Vec<char> = s.chars().collect();
    if r.len() > n {
        let keep = n.saturating_sub(1).max(1).min(r.len());
        return r[..keep].iter().collect::<String>() + "…";
    }
    s
}

/// Go `strings.ToUpper(s[:1]) + s[1:]` on ASCII-led text.
pub fn upper_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Go `strings.ToLower(s[:1]) + s[1:]`.
pub fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Go `allowRate`: at most `n` events per `per`, recording this one when allowed.
pub fn allow_rate(list: &mut Vec<Instant>, n: usize, per: Duration) -> bool {
    let now = Instant::now();
    list.retain(|t| now.duration_since(*t) < per);
    if list.len() >= n {
        return false;
    }
    list.push(now);
    true
}

/// Go `scriptOrigin`: `script:<file base without .clj>`.
pub fn script_origin(file: &str) -> String {
    let base = go_base(file);
    format!("script:{}", base.strip_suffix(".clj").unwrap_or(&base))
}

/// Go `filepath.Base` on a slash- or OS-separated path.
pub fn go_base(p: &str) -> String {
    if p.is_empty() {
        return ".".to_string();
    }
    let t = p.trim_end_matches(['/', std::path::MAIN_SEPARATOR]);
    if t.is_empty() {
        return "/".to_string();
    }
    match t.rfind(['/', std::path::MAIN_SEPARATOR]) {
        Some(i) => t[i + 1..].to_string(),
        None => t.to_string(),
    }
}

/// Go `path.Base(strings.ReplaceAll(p, "\\", "/"))`.
pub fn slash_base(p: &str) -> String {
    let p = p.replace('\\', "/");
    if p.is_empty() {
        return ".".to_string();
    }
    let t = p.trim_end_matches('/');
    if t.is_empty() {
        return "/".to_string();
    }
    match t.rfind('/') {
        Some(i) => t[i + 1..].to_string(),
        None => t.to_string(),
    }
}

static SLUG_BAD: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new("[^a-z0-9]+").unwrap());

/// Go `repo.Slug`.
pub fn slug(s: &str) -> String {
    let lower = s.to_lowercase();
    let replaced = SLUG_BAD.replace_all(&lower, "-");
    let mut s = replaced.trim_matches('-').to_string();
    if s.len() > 32 {
        let mut cut = 32;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s = s[..cut].trim_end_matches('-').to_string();
    }
    if s.is_empty() {
        s = "session".to_string();
    }
    s
}

/// Go `keyHint` (script_view.go): `cmd+shift+a` → `⌘⇧A`.
pub fn key_hint(combo: &str) -> String {
    let mut b = String::new();
    for p in combo.split('+') {
        if p == sb_platform::MOD_KEY {
            b.push_str(MOD_LABEL);
        } else if p == "shift" {
            b.push_str(SHIFT_LABEL);
        } else if p.len() == 1 {
            b.push_str(&p.to_uppercase());
        } else {
            b.push_str(p);
        }
    }
    b
}

/// Go `splitArgs` (script_view.go): one word per name, the rest of the text for the last.
pub fn split_args(names: &[String], text: &str) -> Vec<String> {
    let mut out = vec![String::new(); names.len()];
    let mut rest = text.trim().to_string();
    for i in 0..names.len() {
        if i == names.len() - 1 {
            out[i] = rest;
            break;
        }
        let (word, more) = match rest.find(' ') {
            Some(j) => (rest[..j].to_string(), rest[j + 1..].to_string()),
            None => (rest.clone(), String::new()),
        };
        out[i] = word;
        rest = more.trim().to_string();
    }
    out
}

/// Go `unionKeys`: the sorted keys of both maps.
pub fn union_keys(a: &BTreeMap<String, String>, b: &BTreeMap<String, String>) -> Vec<String> {
    let mut out: Vec<String> = a.keys().chain(b.keys()).cloned().collect();
    out.sort();
    out.dedup();
    out
}

/// Go `hashText`: hex SHA-256.
pub fn hash_text(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

/// Go `camel` (scripts_slots.go): `row-height` → `rowHeight`.
pub fn camel(s: &str) -> String {
    let mut parts: Vec<String> = s.split('-').map(str::to_string).collect();
    for p in parts.iter_mut().skip(1) {
        if !p.is_empty() {
            *p = upper_first_byte(p);
        }
    }
    parts.concat()
}

fn upper_first_byte(s: &str) -> String {
    // Go: strings.ToUpper(parts[i][:1]) + parts[i][1:] (byte-wise; keywords are ASCII).
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Go `stateKeyword`.
pub fn state_keyword(st: State) -> &'static str {
    match st {
        State::Ended => "ended",
        State::Starting => "starting",
        State::Working => "working",
        State::NeedsYou => "needs-you",
        State::Done => "done",
        State::Failed => "failed",
        State::Interrupted => "interrupted",
        State::Waiting => "waiting",
        State::Background => "background",
    }
}

/// Go `phaseOf` (scripts_read.go).
pub fn phase_of(s: &Snapshot) -> String {
    if s.state == State::NeedsYou {
        return "you".to_string();
    }
    if s.state != State::Working && s.state != State::Starting {
        return String::new();
    }
    if s.station.is_empty() {
        return "think".to_string();
    }
    s.station.to_lowercase()
}

/// Go `providerOf`.
pub fn provider_of(m: &Meta) -> String {
    if m.provider.is_empty() {
        "claude".to_string()
    } else {
        m.provider.clone()
    }
}

/// Go `projectOf` (project.go).
pub fn project_of(m: &Meta) -> String {
    let mut name = go_base(&m.cwd);
    if !m.repo.is_empty() {
        name = go_base(&m.repo);
    }
    if !m.host.is_empty() {
        name = format!("{name} ({})", m.host);
    }
    name
}

/// Go `lastReply` (mcp.go): the last assistant text of the last turn.
pub fn last_reply(es: &[Entry]) -> String {
    let mut last = String::new();
    for e in es.iter().rev() {
        if e.kind == EntryKind::Assistant && last.is_empty() {
            last = e.text.clone();
        } else if e.kind == EntryKind::User && e.text.starts_with(sb_core::reflect::REFLECT_LEAD) {
            last = String::new();
        } else if e.kind == EntryKind::User && !last.is_empty() {
            return last;
        }
    }
    last
}

// ---------------------------------------------------------------- Go durations

const NS: i128 = 1;
const US: i128 = 1_000;
const MS: i128 = 1_000_000;
const SEC: i128 = 1_000_000_000;
const MIN: i128 = 60 * SEC;
const HOUR: i128 = 60 * MIN;

/// Go `time.ParseDuration`, in nanoseconds (may be negative).
pub fn parse_go_duration(s: &str) -> Result<i64, String> {
    let orig = s;
    let bad = || format!("time: invalid duration {}", go_quote(orig));
    let mut s = s;
    let mut neg = false;
    if let Some(c) = s.chars().next() {
        if c == '-' || c == '+' {
            neg = c == '-';
            s = &s[1..];
        }
    }
    if s == "0" {
        return Ok(0);
    }
    if s.is_empty() {
        return Err(bad());
    }
    let mut total: i128 = 0;
    while !s.is_empty() {
        let b = s.as_bytes();
        if !(b[0] == b'.' || b[0].is_ascii_digit()) {
            return Err(bad());
        }
        let mut i = 0;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        let int_part = &s[..i];
        let mut frac_part = "";
        if i < b.len() && b[i] == b'.' {
            let start = i + 1;
            i += 1;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            frac_part = &s[start..i];
        }
        if int_part.is_empty() && frac_part.is_empty() {
            return Err(bad());
        }
        let mut j = i;
        while j < b.len() && b[j] != b'.' && !b[j].is_ascii_digit() {
            j += 1;
        }
        let unit = &s[i..j];
        if unit.is_empty() {
            return Err(format!("time: missing unit in duration {}", go_quote(orig)));
        }
        let mult = match unit {
            "ns" => NS,
            "us" | "µs" | "μs" => US,
            "ms" => MS,
            "s" => SEC,
            "m" => MIN,
            "h" => HOUR,
            _ => return Err(format!("time: unknown unit {} in duration {}", go_quote(unit), go_quote(orig))),
        };
        let v: i128 = if int_part.is_empty() { 0 } else { int_part.parse().map_err(|_| bad())? };
        let mut part = v.checked_mul(mult).ok_or_else(bad)?;
        if !frac_part.is_empty() {
            let mut scale = 1i128;
            let mut f = 0i128;
            for c in frac_part.bytes().take(18) {
                f = f * 10 + i128::from(c - b'0');
                scale *= 10;
            }
            part += f * mult / scale;
        }
        total += part;
        if total > i128::from(i64::MAX) {
            return Err(bad());
        }
        s = &s[j..];
    }
    Ok(if neg { -(total as i64) } else { total as i64 })
}

fn go_quote(s: &str) -> String {
    sb_lisp::go_quote(s)
}

fn frac(v: u128, div: u128) -> String {
    let int = v / div;
    let mut rem = v % div;
    if rem == 0 {
        return int.to_string();
    }
    let mut digits = String::new();
    let mut d = div;
    while d > 1 {
        d /= 10;
        digits.push(char::from(b'0' + (rem / d) as u8));
        rem %= d;
    }
    format!("{int}.{}", digits.trim_end_matches('0'))
}

/// Go `time.Duration.String()`.
pub fn go_duration(d: Duration) -> String {
    let n = d.as_nanos();
    if n == 0 {
        return "0s".to_string();
    }
    if n < 1_000_000_000 {
        return if n < 1_000 {
            format!("{n}ns")
        } else if n < 1_000_000 {
            format!("{}µs", frac(n, 1_000))
        } else {
            format!("{}ms", frac(n, 1_000_000))
        };
    }
    let h = n / 3_600_000_000_000;
    let rem = n % 3_600_000_000_000;
    let m = rem / 60_000_000_000;
    let sec = rem % 60_000_000_000;
    let mut out = String::new();
    if h > 0 {
        out.push_str(&format!("{h}h"));
    }
    if h > 0 || m > 0 {
        out.push_str(&format!("{m}m"));
    }
    out.push_str(&format!("{}s", frac(sec, 1_000_000_000)));
    out
}

/// Go `humanDuration`: `"5m0s"` → `"every 5 minutes"`; unparsable names come back as they are.
pub fn human_duration(name: &str) -> String {
    let Ok(d) = parse_go_duration(name) else {
        return name.to_string();
    };
    let d = i128::from(d);
    let unit = |n: i128, one: &str| {
        if n == 1 {
            format!("every {one}")
        } else {
            format!("every {n} {one}s")
        }
    };
    if d % HOUR == 0 {
        return unit(d / HOUR, "hour");
    }
    if d % MIN == 0 {
        return unit(d / MIN, "minute");
    }
    unit(d / SEC, "second")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_durations_print_like_go() {
        let cases = [
            (Duration::ZERO, "0s"),
            (Duration::from_secs(2), "2s"),
            (Duration::from_secs(60), "1m0s"),
            (Duration::from_secs(90), "1m30s"),
            (Duration::from_secs(3600), "1h0m0s"),
            (Duration::from_secs(24 * 3600), "24h0m0s"),
            (Duration::from_millis(50), "50ms"),
            (Duration::from_millis(1500), "1.5s"),
            (Duration::from_micros(3), "3µs"),
            (Duration::from_nanos(100), "100ns"),
            (Duration::from_secs(10), "10s"),
        ];
        for (d, want) in cases {
            assert_eq!(go_duration(d), want, "{d:?}");
        }
    }

    #[test]
    fn go_durations_parse_like_go() {
        assert_eq!(parse_go_duration("30s"), Ok(30 * 1_000_000_000));
        assert_eq!(parse_go_duration("1h30m"), Ok(90 * 60 * 1_000_000_000));
        assert_eq!(parse_go_duration("1.5s"), Ok(1_500_000_000));
        assert_eq!(parse_go_duration("0"), Ok(0));
        assert_eq!(parse_go_duration("-2m"), Ok(-120 * 1_000_000_000));
        assert_eq!(parse_go_duration("1m0s"), Ok(60 * 1_000_000_000));
        assert!(parse_go_duration("").is_err());
        assert!(parse_go_duration("5").is_err());
        assert!(parse_go_duration("5x").is_err());
        assert!(parse_go_duration("soon").is_err());
    }

    #[test]
    fn human_duration_names_the_unit() {
        assert_eq!(human_duration("1m0s"), "every minute");
        assert_eq!(human_duration("5m0s"), "every 5 minutes");
        assert_eq!(human_duration("2h0m0s"), "every 2 hours");
        assert_eq!(human_duration("1h0m0s"), "every hour");
        assert_eq!(human_duration("45s"), "every 45 seconds");
        assert_eq!(human_duration("1s"), "every second");
        assert_eq!(human_duration("nonsense"), "nonsense");
    }

    #[test]
    fn one_line_and_clip() {
        assert_eq!(one_line("  first\nsecond "), "first …");
        assert_eq!(one_line(&"x".repeat(200)).chars().count(), 161);
        assert_eq!(clip("a   b\n c", 10), "a b c");
        assert_eq!(clip("abcdefghij", 5), "abcd…");
        assert_eq!(clip("abc", 1), "a…");
    }

    #[test]
    fn allow_rate_counts_a_window() {
        let mut list = Vec::new();
        for _ in 0..3 {
            assert!(allow_rate(&mut list, 3, Duration::from_secs(60)));
        }
        assert!(!allow_rate(&mut list, 3, Duration::from_secs(60)));
        assert_eq!(list.len(), 3);
        let mut old = vec![Instant::now() - Duration::from_secs(120)];
        assert!(allow_rate(&mut old, 1, Duration::from_secs(60)));
        assert_eq!(old.len(), 1);
    }

    #[test]
    fn origins_and_bases() {
        assert_eq!(script_origin("init.clj"), "script:init");
        assert_eq!(script_origin("scripts/routing.clj"), "script:routing");
        assert_eq!(script_origin("magrathea/.switchboard.clj"), "script:.switchboard");
        assert_eq!(slash_base("C:\\r\\magrathea"), "magrathea");
        assert_eq!(slash_base("/r/magrathea/"), "magrathea");
        assert_eq!(slug("Heart of Gold!"), "heart-of-gold");
        assert_eq!(slug("***"), "session");
        assert_eq!(camel("row-height"), "rowHeight");
        assert_eq!(camel("on-click"), "onClick");
        assert_eq!(camel("gap"), "gap");
    }

    #[test]
    fn key_hints_use_platform_labels() {
        let combo = format!("{}+shift+a", sb_platform::MOD_KEY);
        assert_eq!(key_hint(&combo), format!("{MOD_LABEL}{SHIFT_LABEL}A"));
        assert_eq!(key_hint("alt+enter"), "altenter");
    }

    #[test]
    fn split_args() {
        let names = vec!["goal".to_string(), "prompt".to_string()];
        let got = super::split_args(&names, "  42  find the question ");
        assert_eq!(got[0], "42");
        assert_eq!(got[1], "find the question");
        let got = super::split_args(&names, "42");
        assert_eq!(got[1], "");
    }

    #[test]
    fn hashes_are_hex_sha256() {
        assert_eq!(hash_text(""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }
}
