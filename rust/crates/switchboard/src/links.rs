//! Port of the logic in links.go: finding bare URLs in text and cutting span lists.

use std::sync::OnceLock;

use regex::Regex;

use crate::gourl;

/// Stand-in for `caution::Span` (crates/caution/API.md), same fields, until caution lands.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
    pub color: String,
    pub bg: String,
    pub action: String,
    pub underline: bool,
    pub tip: String,
    pub font: String,
}

impl Span {
    pub fn new(text: impl Into<String>) -> Span {
        Span { text: text.into(), ..Default::default() }
    }
}

fn bare_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // Go RE2's \s is ASCII [\t\n\f\r ].
    RE.get_or_init(|| Regex::new("(?i)https?://[^\t\n\x0c\r <>\"`]+").unwrap())
}

pub fn openable_url(raw: &str) -> bool {
    let Ok(u) = gourl::parse(raw) else { return false };
    match u.scheme.as_str() {
        "http" | "https" => !u.host.is_empty(),
        "mailto" => !u.opaque.is_empty(),
        _ => false,
    }
}

pub fn trim_url_tail(u: &str) -> &str {
    let mut u = u;
    while let Some(&last) = u.as_bytes().last() {
        let drop = b".,;:!?'*_~".contains(&last)
            || (last == b')' && u.matches('(').count() < u.matches(')').count())
            || (last == b']' && u.matches('[').count() < u.matches(']').count());
        if !drop {
            return u;
        }
        u = &u[..u.len() - 1];
    }
    u
}

pub fn as_link(sp: &Span, text: &str, target: &str) -> Span {
    Span {
        text: text.into(),
        color: "$accent".into(),
        underline: true,
        action: target.into(),
        tip: target.into(),
        ..sp.clone()
    }
}

pub fn with_text(sp: &Span, text: &str) -> Span {
    Span { text: text.into(), ..sp.clone() }
}

pub fn link_spans(sp: &Span) -> Vec<Span> {
    let mut out = Vec::new();
    let mut last = 0;
    for m in bare_url_re().find_iter(&sp.text) {
        let target = trim_url_tail(m.as_str());
        if !openable_url(target) {
            continue;
        }
        if m.start() > last {
            out.push(with_text(sp, &sp.text[last..m.start()]));
        }
        out.push(as_link(sp, target, target));
        last = m.start() + target.len();
    }
    if last < sp.text.len() || out.is_empty() {
        out.push(with_text(sp, &sp.text[last..]));
    }
    out
}

pub fn text_spans(text: &str) -> Vec<Span> {
    link_spans(&Span::new(text))
}

pub fn plain_spans(text: &str) -> Vec<Span> {
    vec![Span::new(text)]
}

pub fn span_len(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.text.chars().count()).sum()
}

pub fn span_text(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

pub fn one_line_spans(spans: &[Span]) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for sp in spans {
        let mut sp = sp.clone();
        if out.is_empty() {
            sp.text = sp.text.trim_start().to_string();
            if sp.text.is_empty() {
                continue;
            }
        }
        let (head, cut) = match sp.text.split_once('\n') {
            Some((h, _)) => (h.to_string(), true),
            None => (sp.text.clone(), false),
        };
        sp.bg = String::new();
        out.push(with_text(&sp, &head));
        if cut {
            out.push(Span::new(" …"));
            break;
        }
    }
    if let Some(l) = out.last_mut() {
        if l.text != " …" {
            l.text = l.text.trim_end().to_string();
        }
    }
    if span_len(&out) > 160 {
        let mut k = keep_runes(&out, 160);
        k.push(Span::new("…"));
        return k;
    }
    out
}

pub fn keep_runes(spans: &[Span], mut n: usize) -> Vec<Span> {
    let mut out = Vec::new();
    for sp in spans {
        let r = sp.text.chars().count();
        if r >= n {
            let t: String = sp.text.chars().take(n).collect();
            out.push(with_text(sp, &t));
            return out;
        }
        out.push(sp.clone());
        n -= r;
    }
    out
}

pub fn collapse_spans(spans: &[Span]) -> Vec<Span> {
    let mut flat: Vec<Span> = Vec::new();
    let (mut pending, mut started) = (false, false);
    for sp in spans {
        let mut b = String::new();
        for r in sp.text.chars() {
            if r.is_whitespace() {
                pending = started;
                continue;
            }
            if pending {
                if !sp.action.is_empty() && b.is_empty() && !flat.is_empty() {
                    flat.last_mut().unwrap().text.push(' ');
                } else {
                    b.push(' ');
                }
                pending = false;
            }
            b.push(r);
            started = true;
        }
        if !b.is_empty() {
            let mut s = with_text(sp, &b);
            s.bg = String::new();
            flat.push(s);
        }
    }
    flat
}

pub fn clip_spans(spans: &[Span], n: usize) -> Vec<Span> {
    let flat = collapse_spans(spans);
    if span_len(&flat) <= n {
        return flat;
    }
    let mut k = keep_runes(&flat, n.saturating_sub(1).max(1));
    k.push(Span::new("…"));
    k
}

pub fn reflow_spans(spans: &[Span], shown: &str) -> Vec<Span> {
    let runes: Vec<char> = shown.chars().collect();
    let mut out = Vec::new();
    let mut at = 0;
    for sp in spans {
        if at >= runes.len() {
            break;
        }
        let end = (at + sp.text.chars().count()).min(runes.len());
        out.push(with_text(sp, &runes[at..end].iter().collect::<String>()));
        at = end;
    }
    if at < runes.len() {
        out.push(Span::new(runes[at..].iter().collect::<String>()));
    }
    out
}

#[cfg(test)]
pub(crate) fn found_links(spans: &[Span]) -> Vec<String> {
    spans.iter().filter(|s| !s.action.is_empty()).map(|s| format!("{} -> {}", s.text, s.action)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bare-URL cases of TestLinks (the markdown ones need markdown.go, ported with sb-ui).
    #[test]
    fn links() {
        for (md, want) in [
            ("Deep Thought opened a PR at https://h2g2.example/pull/42", vec!["https://h2g2.example/pull/42 -> https://h2g2.example/pull/42"]),
            ("Read https://h2g2.example/towel.", vec!["https://h2g2.example/towel -> https://h2g2.example/towel"]),
            ("Arthur, Ford (see https://h2g2.example/vogon), and Trillian", vec!["https://h2g2.example/vogon -> https://h2g2.example/vogon"]),
            (
                "Zaphod: https://h2g2.example/wiki/Zaphod_(president), twice",
                vec!["https://h2g2.example/wiki/Zaphod_(president) -> https://h2g2.example/wiki/Zaphod_(president)"],
            ),
            ("Ask `https://h2g2.example/marvin` why", vec!["https://h2g2.example/marvin -> https://h2g2.example/marvin"]),
            ("curl https://h2g2.example/babel-fish\n", vec!["https://h2g2.example/babel-fish -> https://h2g2.example/babel-fish"]),
            ("The answer is 42.", vec![]),
            ("javascript:alert(42) http:// no-host", vec![]),
        ] {
            assert_eq!(found_links(&text_spans(md)), want, "{md:?}");
        }
    }

    #[test]
    fn links_survive_clipping() {
        let spans = clip_spans(&text_spans("Ford opened https://h2g2.example/pull/4242424242 for review"), 30);
        assert_eq!(span_text(&spans), "Ford opened https://h2g2.exam…");
        assert_eq!(found_links(&spans), vec!["https://h2g2.exam -> https://h2g2.example/pull/4242424242"]);
    }

    #[test]
    fn one_line_and_reflow() {
        let s = one_line_spans(&[Span::new("  first line\nsecond")]);
        assert_eq!(span_text(&s), "first line …");
        let r = reflow_spans(&[Span::new("ab"), Span { text: "cd".into(), bold: true, ..Default::default() }], "abcdef");
        assert_eq!(r.len(), 3);
        assert!(r[1].bold && r[1].text == "cd" && r[2].text == "ef");
    }
}
