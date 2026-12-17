//! Pure helpers behind the dispatcher's tools (mcp.go): matching a session
//! reference, state words, questions and their answers, prompt lines.

use crate::gojson;
use sb_core::types::{Entry, EntryKind, Sub};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write;

/// Go `reflectLead` (reflect.go).
pub const REFLECT_LEAD: &str = "[switchboard] This session is ending.";

/// Go `lastReply` (mcp.go).
pub fn last_reply(es: &[Entry]) -> String {
    let mut last = String::new();
    for e in es.iter().rev() {
        if e.kind == EntryKind::Assistant && last.is_empty() {
            last = e.text.clone();
        } else if e.kind == EntryKind::User && e.text.starts_with(REFLECT_LEAD) {
            last.clear();
        } else if e.kind == EntryKind::User && !last.is_empty() {
            return last;
        }
    }
    last
}

/// Go `oneLine` (agent.go).
pub fn one_line(s: &str) -> String {
    let mut s = s.trim().to_string();
    if let Some(i) = s.find('\n') {
        s.truncate(i);
        s.push_str(" …");
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() > 160 {
        let mut out: String = chars[..160].iter().collect();
        out.push('…');
        return out;
    }
    s
}

/// Go `userLine` (attach.go).
pub fn user_line(e: &Entry) -> String {
    match e.images.len() {
        1 => format!("{} [1 image]", e.text).trim().to_string(),
        n if n > 1 => format!("{} [{n} images]", e.text).trim().to_string(),
        _ => e.text.clone(),
    }
}

/// Go `background` (agent.go).
pub fn background(subs: &[Sub]) -> Vec<&Sub> {
    subs.iter().filter(|s| s.bg).collect()
}

/// Go `widgetSummary` (widget_agent.go).
pub fn widget_summary(e: &Entry) -> String {
    let Some(w) = &e.widget else { return String::new() };
    let kind = w.get("kind").and_then(Value::as_str).unwrap_or_default();
    let id = w.get("id").and_then(Value::as_str).unwrap_or_default();
    let title = w.get("title").and_then(Value::as_str).unwrap_or_default();
    let mut s = format!("{kind} {id}");
    if !title.is_empty() {
        s.push_str(": ");
        s.push_str(title);
    }
    if let Some(ans) = &e.answer {
        s.push_str(", answered ");
        s.push_str(&gojson::marshal_value(ans));
    }
    s
}

/// Go `turnByName` (work.go).
pub fn turn_by_name(by: &str) -> &'static str {
    match by {
        "user" => "the user",
        "dispatcher" => "you",
        "user and dispatcher" => "you and the user",
        "switchboard" => "Switchboard",
        "script" => "the user's script",
        "session" => "another session",
        "background" => "its background work",
        _ => "",
    }
}

/// Go `cloudName` (cloud.go).
pub fn cloud_name(kind: &str) -> &'static str {
    if kind == "codex" {
        "Codex cloud"
    } else {
        "Claude Code on the web"
    }
}

/// Go `strconv.Quote` (`%q`).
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
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c if c.is_control() || c == '\u{feff}' => {
                if (c as u32) < 0x10000 {
                    let _ = write!(out, "\\u{:04x}", c as u32);
                } else {
                    let _ = write!(out, "\\U{:08x}", c as u32);
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub use sb_core::types::{Question, QuestionOption};

/// Why a session reference did not resolve.
#[derive(Debug, Clone, PartialEq)]
pub enum MatchError {
    /// Go `errNoMatch`: nothing matched.
    NoMatch(String),
    /// Several sessions matched.
    Ambiguous(String),
}

impl std::fmt::Display for MatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MatchError::NoMatch(r) => write!(f, "no session matches {}", go_quote(r)),
            MatchError::Ambiguous(m) => f.write_str(m),
        }
    }
}

/// Go `matchSession`: an exact id, else a unique id prefix of 4 or more
/// characters, else a unique title ignoring case. `fields` gives (id, title).
pub fn match_session<T: Clone>(list: &[T], r: &str, fields: impl Fn(&T) -> (String, String)) -> Result<T, MatchError> {
    let r = r.trim();
    let mut by_title = Vec::new();
    let mut by_prefix = Vec::new();
    for a in list {
        let (id, title) = fields(a);
        if id == r {
            return Ok(a.clone());
        }
        if r.len() >= 4 && id.starts_with(r) {
            by_prefix.push(a);
        }
        if eq_fold(&title, r) {
            by_title.push(a);
        }
    }
    for c in [by_prefix, by_title] {
        match c.len() {
            0 => {}
            1 => return Ok(c[0].clone()),
            n => return Err(MatchError::Ambiguous(format!("{} matches {n} sessions; use the id", go_quote(r)))),
        }
    }
    Err(MatchError::NoMatch(r.to_string()))
}

/// Go `strings.EqualFold` (Unicode simple folding, close enough via lowercase).
pub fn eq_fold(a: &str, b: &str) -> bool {
    a == b || a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

/// Go `stateMatches`: `state` is the session's state word (State.String()).
pub fn state_matches(state: &str, want: &str) -> bool {
    let want = match want.to_lowercase().as_str() {
        "ready" => "Done".to_string(),
        "stopped" => "Ended".to_string(),
        "background" => "Background work".to_string(),
        _ => want.to_string(),
    };
    eq_fold(state, &want)
}

/// Go `promptLine`.
pub fn prompt_line(tool: &str, summary: &str) -> String {
    if summary.is_empty() {
        tool.to_string()
    } else {
        format!("{tool}: {summary}")
    }
}

/// Go `writeQuestions`.
pub fn write_questions(b: &mut String, qs: &[Question]) {
    for q in qs {
        let _ = writeln!(b, "    Question {} (multiSelect {}): {}", go_quote(&q.header), q.multi_select, q.question);
        for o in &q.options {
            let _ = write!(b, "      - {}", o.label);
            if !o.description.is_empty() {
                let _ = write!(b, ": {}", o.description);
            }
            b.push('\n');
        }
    }
}

/// Go `questionIndex`.
pub fn question_index(qs: &[Question], r: &str) -> Result<usize, String> {
    if r.is_empty() {
        if qs.len() == 1 {
            return Ok(0);
        }
        return Err(format!("the session asks {} questions; name each answer's question by its text or header", qs.len()));
    }
    if let Some(i) = qs.iter().position(|q| q.question == r) {
        return Ok(i);
    }
    if let Some(i) = qs.iter().position(|q| eq_fold(&q.header, r)) {
        return Ok(i);
    }
    Err(format!("no question {} is waiting", go_quote(r)))
}

/// Go `questionAnswers`: checks answer_question's `answers` against the
/// questions and returns question text → answer.
pub fn question_answers(qs: &[Question], raw: Option<&Value>) -> Result<BTreeMap<String, String>, String> {
    let empty = Vec::new();
    let list = raw.and_then(Value::as_array).unwrap_or(&empty);
    let mut given: BTreeMap<usize, String> = BTreeMap::new();
    for item in list {
        let get = |k: &str| item.get(k);
        let r = get("question").and_then(Value::as_str).unwrap_or_default();
        let qi = question_index(qs, r.trim())?;
        let q = &qs[qi];
        if given.contains_key(&qi) {
            return Err(format!("{} is answered twice", go_quote(&q.question)));
        }
        let other = get("other").and_then(Value::as_str).unwrap_or_default().trim().to_string();
        let labels: Vec<String> = get("labels")
            .and_then(Value::as_array)
            .map(|ls| ls.iter().filter_map(Value::as_str).map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
            .unwrap_or_default();
        let qq = go_quote(&q.question);
        if !other.is_empty() && !labels.is_empty() {
            return Err(format!("{qq}: give labels or other, not both"));
        }
        if !other.is_empty() {
            given.insert(qi, other);
            continue;
        }
        if labels.is_empty() {
            return Err(format!("{qq} has no answer: give labels or other"));
        }
        if labels.len() > 1 && !q.multi_select {
            return Err(format!("{qq} takes one option, not {}", labels.len()));
        }
        let names: Vec<&str> = q.options.iter().map(|o| o.label.as_str()).collect();
        let chosen: Vec<&str> = names.iter().copied().filter(|n| labels.iter().any(|l| l == n)).collect();
        for l in &labels {
            if !names.contains(&l.as_str()) {
                return Err(format!(
                    "{qq} has no option {}; its options are {}, or give other with the user's own words",
                    go_quote(l),
                    names.join(", ")
                ));
            }
        }
        given.insert(qi, chosen.join(", "));
    }
    let mut picks = BTreeMap::new();
    for (qi, q) in qs.iter().enumerate() {
        match given.get(&qi) {
            Some(a) if !a.is_empty() => {
                picks.insert(q.question.clone(), a.clone());
            }
            _ => return Err(format!("{} has no answer: give labels or other", go_quote(&q.question))),
        }
    }
    Ok(picks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn q(question: &str, header: &str, multi: bool, labels: &[&str]) -> Question {
        Question {
            question: question.into(),
            header: header.into(),
            multi_select: multi,
            options: labels.iter().map(|l| QuestionOption { label: l.to_string(), description: String::new() }).collect(),
        }
    }

    #[test]
    fn answers_are_checked_against_the_questions() {
        let qs = vec![q("Which towel?", "Towel", false, &["Blue", "Red"]), q("Snacks?", "Food", true, &["Tea", "Peanuts"])];
        let ok = question_answers(&qs, Some(&json!([
            {"question": "towel", "labels": ["Red"]},
            {"question": "Snacks?", "labels": ["Peanuts", "Tea"]},
        ])))
        .unwrap();
        assert_eq!(ok["Which towel?"], "Red");
        assert_eq!(ok["Snacks?"], "Tea, Peanuts", "labels keep the options' order");
        let err = |v: Value| question_answers(&qs, Some(&v)).unwrap_err();
        assert_eq!(err(json!([{"labels": ["Red"]}])), "the session asks 2 questions; name each answer's question by its text or header");
        assert_eq!(err(json!([{"question": "Towel", "labels": ["Red", "Blue"]}])), "\"Which towel?\" takes one option, not 2");
        assert_eq!(
            err(json!([{"question": "Towel", "labels": ["Green"]}])),
            "\"Which towel?\" has no option \"Green\"; its options are Blue, Red, or give other with the user's own words"
        );
        assert_eq!(err(json!([{"question": "Towel", "other": "mine"}])), "\"Snacks?\" has no answer: give labels or other");
        assert_eq!(err(json!([{"question": "Towel", "other": "x", "labels": ["Red"]}])), "\"Which towel?\": give labels or other, not both");
        assert_eq!(err(json!([{"question": "Towel", "other": "x"}, {"question": "Which towel?", "other": "y"}])), "\"Which towel?\" is answered twice");
        assert_eq!(err(json!([{"question": "Lunch", "other": "x"}])), "no question \"Lunch\" is waiting");
        let one = vec![qs[0].clone()];
        assert_eq!(question_answers(&one, Some(&json!([{"other": " my own "}]))).unwrap()["Which towel?"], "my own");
    }

    #[test]
    fn sessions_match_by_id_prefix_then_title() {
        let list = vec![("abcd1234", "Marvin"), ("abcd9999", "Deep Thought"), ("ffff0000", "marvin")];
        let f = |a: &(&str, &str)| (a.0.to_string(), a.1.to_string());
        assert_eq!(match_session(&list, "abcd1234", f).unwrap().1, "Marvin");
        assert_eq!(match_session(&list, " ffff", f).unwrap().1, "marvin");
        assert_eq!(match_session(&list, "abcd", f).unwrap_err().to_string(), "\"abcd\" matches 2 sessions; use the id");
        assert_eq!(match_session(&list, "abc", f).unwrap_err(), MatchError::NoMatch("abc".into()));
        assert_eq!(match_session(&list, "MARVIN", f).unwrap_err().to_string(), "\"MARVIN\" matches 2 sessions; use the id");
        assert_eq!(match_session(&list, "deep thought", f).unwrap().0, "abcd9999");
        assert_eq!(match_session(&list, "Agrajag", f).unwrap_err().to_string(), "no session matches \"Agrajag\"");
    }

    #[test]
    fn old_state_words_still_match() {
        assert!(state_matches("Done", "ready"));
        assert!(state_matches("Ended", "Stopped"));
        assert!(state_matches("Background work", "background"));
        assert!(state_matches("Needs you", "needs YOU"));
        assert!(!state_matches("Done", "Ended"));
    }

    #[test]
    fn questions_print_like_go() {
        let mut b = String::new();
        let mut x = q("Which towel?", "Towel \"T\"", false, &["Blue"]);
        x.options[0].description = "calm".into();
        write_questions(&mut b, &[x]);
        assert_eq!(b, "    Question \"Towel \\\"T\\\"\" (multiSelect false): Which towel?\n      - Blue: calm\n");
        assert_eq!(go_quote("a\tb\u{1}é"), "\"a\\tb\\x01é\"");
    }
}
