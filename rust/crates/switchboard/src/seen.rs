//! Port of the logic in seen.go: which messages are new since the user last looked.

use chrono::{DateTime, Datelike, Local, TimeZone, Utc};

use crate::shim::{Entry, EntryKind, Snapshot, Time};

pub fn labelled_other(e: &Entry) -> bool {
    match e.kind {
        EntryKind::Assistant | EntryKind::Error => true,
        EntryKind::User => matches!(e.from.as_str(), "dispatcher" | "switchboard" | "parent"),
        _ => false,
    }
}

/// The index of the first message from someone else after `seen`, or -1.
pub fn new_since(es: &[Entry], seen: Time) -> i64 {
    let Some(seen) = seen else { return -1 };
    for (i, e) in es.iter().enumerate() {
        if labelled_other(e) && e.at.is_some_and(|at| at > seen) {
            return i as i64;
        }
    }
    -1
}

pub fn unseen(s: &Snapshot) -> bool {
    new_since(&s.entries, s.meta.seen) >= 0
}

pub fn newest_at(es: &[Entry]) -> Time {
    es.iter().filter_map(|e| e.at).max()
}

/// The tooltip on a message's gutter, in `now`'s time zone.
pub fn sent_label<Tz: TimeZone>(at: Time, now: DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let Some(at) = at else { return String::new() };
    let at = at.with_timezone(&now.timezone());
    let ago = now.clone().signed_duration_since(at.clone());
    if (at.year(), at.month(), at.day()) == (now.year(), now.month(), now.day()) {
        return format!("{} · {}", at.format("%H:%M"), since_label(ago));
    }
    if at.year() == now.year() {
        return at.format("%a %-d %b %H:%M").to_string();
    }
    at.format("%a %-d %b %Y %H:%M").to_string()
}

pub fn sent_label_local(at: Time) -> String {
    sent_label(at, Local::now())
}

pub fn since_label(d: chrono::TimeDelta) -> String {
    let secs = d.num_seconds();
    if d < chrono::TimeDelta::minutes(1) {
        "just now".into()
    } else if secs < 3600 {
        format!("{} min ago", d.num_minutes())
    } else if secs < 2 * 3600 {
        "1 hour ago".into()
    } else {
        format!("{} hours ago", d.num_hours())
    }
}

/// a.markSeen: moves the seen mark forward only.
pub fn mark_seen(seen: &mut Time, t: Time) -> bool {
    match (t, *seen) {
        (None, _) => false,
        (Some(t), Some(s)) if t <= s => false,
        (Some(t), _) => {
            *seen = Some(t);
            true
        }
    }
}

pub fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;

    #[test]
    fn new_since_finds_the_first_other_message() {
        let t0 = utc(2026, 12, 9, 10, 0);
        let at = |m: i64| Some(t0 + TimeDelta::minutes(m));
        let e = |kind, text: &str, from: &str, at: Time| Entry { kind, text: text.into(), from: from.into(), at, ..Default::default() };
        let es = vec![
            e(EntryKind::User, "hi", "", at(0)),
            e(EntryKind::Assistant, "hello", "", at(1)),
            e(EntryKind::User, "more", "", at(5)),
            Entry { kind: EntryKind::Tool, tool: "Bash".into(), at: at(6), ..Default::default() },
            e(EntryKind::Note, "note", "", at(6)),
            e(EntryKind::User, "[switchboard] done", "switchboard", at(7)),
            e(EntryKind::Assistant, "ok", "", at(8)),
            e(EntryKind::Assistant, "old replay", "", None),
        ];
        for (seen, want) in [(None, -1), (at(0), 1), (at(1), 5), (at(7), 6), (at(8), -1)] {
            assert_eq!(new_since(&es, seen), want, "newSince({seen:?})");
        }
    }

    #[test]
    fn sent_labels() {
        let now = utc(2026, 12, 9, 15, 0);
        assert_eq!(sent_label(Some(utc(2026, 12, 9, 14, 30)), now), "14:30 · 30 min ago");
        assert_eq!(sent_label(Some(utc(2026, 12, 9, 14, 59)), now), "14:59 · 1 min ago");
        assert_eq!(sent_label(Some(utc(2026, 12, 9, 13, 30)), now), "13:30 · 1 hour ago");
        assert_eq!(sent_label(Some(utc(2026, 12, 9, 10, 0)), now), "10:00 · 5 hours ago");
        assert_eq!(sent_label(Some(utc(2026, 3, 1, 9, 5)), now), "Sun 1 Mar 09:05");
        assert_eq!(sent_label(Some(utc(2025, 3, 1, 9, 5)), now), "Sat 1 Mar 2025 09:05");
        assert_eq!(sent_label(None, now), "");
    }

    #[test]
    fn mark_seen_only_moves_forward() {
        let mut s = None;
        assert!(mark_seen(&mut s, Some(utc(2026, 1, 1, 0, 0))));
        assert!(!mark_seen(&mut s, Some(utc(2025, 1, 1, 0, 0))));
        assert!(!mark_seen(&mut s, None));
    }
}
