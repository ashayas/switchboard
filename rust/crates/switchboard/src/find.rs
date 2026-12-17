//! Port of the logic in find.go: find-in-session matching and highlighting.

use crate::files::FileLinker;
use crate::links::Span;
use crate::search::go_lower;
use crate::shim::{Entry, EntryKind};

pub const FIND_MIN_RUNES: usize = 2;
pub const FIND_NEAR: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FindHit {
    pub entry: usize,
    pub n: usize,
}

/// The searchable spans of an entry. `markdown` renders assistant text (markdown.go, sb-ui).
pub fn entry_spans(e: &Entry, l: Option<&FileLinker>, markdown: &dyn Fn(&str, Option<&FileLinker>) -> Vec<Span>) -> Vec<Span> {
    match e.kind {
        EntryKind::User => {
            let mut text = e.text.as_str();
            if e.from == "switchboard" {
                text = text.strip_prefix("[switchboard]").unwrap_or(text).trim();
            }
            if text.is_empty() {
                return Vec::new();
            }
            vec![Span::new(text)]
        }
        EntryKind::Assistant => markdown(&e.text, l),
        EntryKind::Error => vec![Span { text: e.text.clone(), mono: true, ..Default::default() }],
        _ => Vec::new(),
    }
}

pub fn find_ranges(spans: &[Span], q: &str) -> Vec<[usize; 2]> {
    find_in(&lower_text(spans), &go_lower(q))
}

pub fn lower_text(spans: &[Span]) -> String {
    spans.iter().map(|s| go_lower(&s.text)).collect()
}

/// Rune ranges of every non-overlapping match of `needle` in `low`.
pub fn find_in(low: &str, needle: &str) -> Vec<[usize; 2]> {
    if needle.is_empty() {
        return Vec::new();
    }
    let n = needle.chars().count();
    let mut out = Vec::new();
    let (mut at, mut runes) = (0usize, 0usize);
    while let Some(k) = low[at..].find(needle) {
        runes += low[at..at + k].chars().count();
        out.push([runes, runes + n]);
        runes += n;
        at += k + needle.len();
    }
    out
}

pub fn mark_spans(spans: &[Span], ranges: &[[usize; 2]], cur: i64) -> Vec<Span> {
    let mut out = Vec::new();
    let (mut at, mut ri) = (0usize, 0usize);
    for sp in spans {
        let r: Vec<char> = sp.text.chars().collect();
        let (lo, hi) = (at, at + r.len());
        let mut p = lo;
        while p < hi {
            while ri < ranges.len() && ranges[ri][1] <= p {
                ri += 1;
            }
            let mut piece = sp.clone();
            let mut end = hi;
            if ri < ranges.len() && ranges[ri][0] <= p {
                end = hi.min(ranges[ri][1]);
                piece.bg = "$needBg".into();
                piece.color = "$ink".into();
                if ri as i64 == cur {
                    piece.bg = "$stNeed".into();
                    piece.color = "$bg".into();
                }
            } else if ri < ranges.len() {
                end = hi.min(ranges[ri][0]);
            }
            piece.text = r[p - lo..end - lo].iter().collect();
            out.push(piece);
            p = end;
        }
        at = hi;
    }
    out
}

/// The count label of the find bar (findBar.paint).
pub fn count_label(q: &str, hits: usize, cur: i64) -> String {
    let short = q.chars().count() < FIND_MIN_RUNES;
    if q.is_empty() {
        String::new()
    } else if hits == 0 {
        "No matches".into()
    } else if short && hits == 1 {
        "1 match".into()
    } else if short {
        format!("{hits} matches")
    } else {
        format!("{} of {hits}", cur + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_marks() {
        let spans = vec![Span::new("Zaphod met "), Span { text: "ZAPHOD".into(), bold: true, ..Default::default() }, Span::new(" on Magrathea")];
        let rs = find_ranges(&spans, "zaphod");
        assert!(rs.len() == 2 && rs[1] == [11, 17], "ranges {rs:?}");
        let out = mark_spans(&spans, &rs, 1);
        let want = vec![
            Span { text: "Zaphod".into(), bg: "$needBg".into(), color: "$ink".into(), ..Default::default() },
            Span::new(" met "),
            Span { text: "ZAPHOD".into(), bold: true, bg: "$stNeed".into(), color: "$bg".into(), ..Default::default() },
            Span::new(" on Magrathea"),
        ];
        assert_eq!(out, want);
        let across = mark_spans(&spans, &find_ranges(&spans, "met zap"), -1);
        assert!(
            across[1].text == "met " && across[2].text == "ZAP" && across[2].bg == "$needBg" && across[3].text == "HOD",
            "across spans {across:?}"
        );
    }

    #[test]
    fn counts() {
        assert_eq!(count_label("", 0, -1), "");
        assert_eq!(count_label("zz", 0, -1), "No matches");
        assert_eq!(count_label("z", 1, 0), "1 match");
        assert_eq!(count_label("z", 3, 0), "3 matches");
        assert_eq!(count_label("zz", 3, 1), "2 of 3");
    }
}
