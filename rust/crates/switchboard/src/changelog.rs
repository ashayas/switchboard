//! Port of the logic in changelog.go: release notes shown after an update.

/// The CHANGELOG.md this build ships (Go embeds it with go:embed).
pub const CHANGELOG_TEXT: &str = include_str!("../CHANGELOG.md");

/// update.ParseTag (sb-update owns it; the same rule here so this crate stands alone).
pub fn parse_tag(s: &str) -> Option<[i64; 3]> {
    let s = s.trim();
    let s = s.strip_prefix('v').unwrap_or(s);
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let mut out = [0i64; 3];
    for (i, p) in parts.iter().enumerate() {
        out[i] = go_atoi(p).filter(|n| *n >= 0)?;
    }
    Some(out)
}

/// strconv.Atoi: optional sign, decimal digits.
fn go_atoi(s: &str) -> Option<i64> {
    let d = s.strip_prefix(['+', '-']).unwrap_or(s);
    if d.is_empty() || !d.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// update.NewerTag: next is newer than cur.
pub fn newer_tag(cur: &str, next: &str) -> bool {
    match (parse_tag(cur), parse_tag(next)) {
        (Some(a), Some(b)) => b > a,
        _ => false,
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Release {
    pub version: String,
    pub notes: String,
}

pub fn parse_changelog(text: &str) -> Vec<Release> {
    let mut out: Vec<Release> = Vec::new();
    let mut cur: Option<usize> = None;
    for ln in text.split('\n') {
        if let Some(h) = ln.strip_prefix("## ") {
            cur = None;
            let h = h.trim();
            let v = h.strip_prefix('v').unwrap_or(h);
            if parse_tag(v).is_some() {
                out.push(Release { version: v.into(), notes: String::new() });
                cur = Some(out.len() - 1);
            }
            continue;
        }
        if let Some(i) = cur {
            out[i].notes.push_str(ln);
            out[i].notes.push('\n');
        }
    }
    for r in &mut out {
        r.notes = r.notes.trim().to_string();
    }
    out.sort_by(|a, b| {
        if newer_tag(&b.version, &a.version) {
            std::cmp::Ordering::Less
        } else if newer_tag(&a.version, &b.version) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
    out
}

pub fn same_tag(a: &str, b: &str) -> bool {
    parse_tag(a).is_some() && !newer_tag(a, b) && !newer_tag(b, a)
}

pub fn changes_since(rels: &[Release], last: &str, cur: &str) -> Vec<Release> {
    if parse_tag(cur).is_none() || same_tag(last, cur) {
        return Vec::new();
    }
    let known = parse_tag(last).is_some();
    rels.iter()
        .filter(|r| !newer_tag(cur, &r.version) && !r.notes.is_empty())
        .filter(|r| (known && newer_tag(last, &r.version)) || (!known && same_tag(&r.version, cur)))
        .cloned()
        .collect()
}

pub fn changes_up_to(rels: &[Release], cur: &str) -> Vec<Release> {
    let ok = parse_tag(cur).is_some();
    rels.iter().filter(|r| !r.notes.is_empty() && (!ok || !newer_tag(cur, &r.version))).cloned().collect()
}

/// The markdown and dialog height of the "What's new" dialog (View.showNews).
pub fn news_markdown(rels: &[Release]) -> (String, f64) {
    let mut b = String::new();
    let mut lines = 0usize;
    for (i, r) in rels.iter().enumerate() {
        if i > 0 {
            b.push('\n');
        }
        b.push_str(&format!("## {}\n{}\n", r.version, r.notes));
        lines += 2 + r.notes.matches('\n').count() + 1;
    }
    (b, (110.0 + 22.0 * lines as f64).min(520.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_LOG: &str = "# Changelog

## Unreleased

- next

## 0.3.0

- three

## 0.10.0

- ten

## v0.2.0

- two

## 0.1.0

- one
";

    fn versions(rels: &[Release]) -> Vec<String> {
        rels.iter().map(|r| r.version.clone()).collect()
    }

    #[test]
    fn parse_changelog() {
        let rels = super::parse_changelog(SAMPLE_LOG);
        assert_eq!(versions(&rels), vec!["0.10.0", "0.3.0", "0.2.0", "0.1.0"]);
        assert_eq!(rels[1].notes, "- three");
    }

    #[test]
    fn changes_since() {
        let rels = super::parse_changelog(SAMPLE_LOG);
        for (last, cur, want) in [
            ("0.1.0", "0.3.0", vec!["0.3.0", "0.2.0"]),
            ("0.2.0", "0.3.0", vec!["0.3.0"]),
            ("", "0.3.0", vec!["0.3.0"]),
            ("dev", "0.3.0", vec!["0.3.0"]),
            ("0.3.0", "0.3.0", vec![]),
            ("0.10.0", "0.3.0", vec![]),
            ("0.1.0", "dev", vec![]),
            ("0.3.0", "0.4.0", vec![]),
        ] {
            assert_eq!(versions(&super::changes_since(&rels, last, cur)), want, "changesSince({last:?}, {cur:?})");
        }
    }

    #[test]
    fn the_shipped_changelog_parses() {
        let rels = super::parse_changelog(CHANGELOG_TEXT);
        assert!(!rels.is_empty() && rels.iter().all(|r| parse_tag(&r.version).is_some()));
    }
}
