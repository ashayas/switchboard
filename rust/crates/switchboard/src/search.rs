//! Port of search.go: the session search box.

use crate::shim::{short_path, Meta, Snapshot};

/// Go's strings.Map(unicode.ToLower, s): one rune for one rune.
pub fn go_lower(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii() { c.to_ascii_lowercase() } else { c.to_lowercase().next().unwrap_or(c) }).collect()
}

pub fn search_words(q: &str) -> Vec<String> {
    go_lower(q).split_whitespace().map(str::to_string).collect()
}

pub fn archived_prompt(m: &Meta) -> &str {
    if m.prompt.is_empty() {
        &m.brief
    } else {
        &m.prompt
    }
}

pub fn search_folder(m: &Meta) -> String {
    if m.host.is_empty() {
        short_path(&m.cwd)
    } else {
        m.cwd.clone()
    }
}

pub fn search_session(s: &Snapshot, words: &[String]) -> (bool, String) {
    let m = &s.meta;
    let prompt = archived_prompt(m);
    let branch = if s.branch.is_empty() { &m.work_branch } else { &s.branch };
    let hay = go_lower(&[m.title.as_str(), prompt, &m.goal, &search_folder(m), branch].join("\n"));
    if !contains_all(&hay, words) {
        return (false, String::new());
    }
    if words.is_empty() || contains_all(&go_lower(&m.title), words) {
        return (true, String::new());
    }
    (true, snippet(prompt, words, 90))
}

pub fn contains_all(hay: &str, words: &[String]) -> bool {
    words.iter().all(|w| hay.contains(w.as_str()))
}

pub fn snippet(text: &str, words: &[String], n: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let low = go_lower(&text);
    if low.len() != text.len() {
        return String::new();
    }
    let at = words.iter().filter_map(|w| low.find(w.as_str())).min();
    let Some(at) = at else { return String::new() };
    let r: Vec<char> = text.chars().collect();
    let mut start = text[..at].chars().count() as i64 - (n / 3) as i64;
    let mut pre = "…";
    if start <= 0 {
        start = 0;
        pre = "";
    }
    let start = start as usize;
    let (mut end, mut post) = (start + n, "…");
    if end >= r.len() {
        end = r.len();
        post = "";
    }
    format!("{pre}{}{post}", r[start..end].iter().collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(m: Meta) -> Snapshot {
        Snapshot { meta: m, ..Default::default() }
    }

    #[test]
    fn search_title() {
        let s = snap(Meta { title: "Fix Login Bug".into(), prompt: "the login page breaks".into(), ..Default::default() });
        assert_eq!(search_session(&s, &search_words("login BUG")), (true, String::new()));
    }

    #[test]
    fn search_prompt() {
        let s = snap(Meta { title: "Auth".into(), prompt: "Users report the   session cookie expires early".into(), ..Default::default() });
        assert_eq!(search_session(&s, &search_words("cookie")), (true, "Users report the session cookie expires early".into()));
    }

    #[test]
    fn search_brief() {
        let s = snap(Meta { title: "Auth".into(), brief: "rotate keys".into(), ..Default::default() });
        assert!(search_session(&s, &search_words("rotate")).0, "brief not matched");
    }

    #[test]
    fn search_fields() {
        let mut s = snap(Meta {
            title: "x".into(),
            goal: "billing".into(),
            cwd: "/srv/payments".into(),
            host: "box".into(),
            work_branch: "feat/refunds".into(),
            ..Default::default()
        });
        assert!(search_session(&s, &search_words("billing payments refunds")).0, "fields not matched");
        s.branch = "main".into();
        assert!(!search_session(&s, &search_words("refunds")).0, "work branch used over live branch");
    }

    #[test]
    fn search_all_words() {
        let s = snap(Meta { title: "Fix login".into(), prompt: "page".into(), ..Default::default() });
        assert!(!search_session(&s, &search_words("login signup")).0, "matched with a missing word");
        assert!(search_session(&s, &[]).0, "empty query hid a session");
    }

    #[test]
    fn snippet_window() {
        let text = "aaaaaaaaaa bbbbbbbbbb cccccccccc dddddddddd needle eeeeeeeeee ffffffffff";
        assert_eq!(snippet(text, &["needle".into()], 20), "…ddddd needle eeeeeee…");
    }
}
