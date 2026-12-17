//! Port of done.go's logic: done goals summary, sorting, and relative timestamp labels.

use chrono::{DateTime, Datelike, FixedOffset};
use sb_core::agent::Snapshot;
use sb_core::time::GoTime;

use crate::links::Span;
use crate::recap::Spend;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DoneGoal {
    pub name: String,
    pub at: GoTime,
    pub stamped: bool,
    pub sessions: usize,
    pub cost: Spend,
    pub preview: Vec<Span>,
}

/// Go's `(s Snapshot) lastActive() time.Time`.
pub fn last_active(s: &Snapshot) -> GoTime {
    if s.last_at > s.meta.created {
        s.last_at
    } else {
        s.meta.created
    }
}

/// Go's `sortDoneGoals`: stamped/non-zero timestamps before zero, newer first, then name ascending.
pub fn sort_done_goals(gs: &mut [DoneGoal]) {
    gs.sort_by(|a, b| {
        let az = a.at.is_zero();
        let bz = b.at.is_zero();
        if az != bz {
            return if az { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Less };
        }
        if a.at != b.at {
            return b.at.cmp(&a.at);
        }
        a.name.cmp(&b.name)
    });
}

/// Go's `agoLabel(at, now time.Time) string`.
pub fn ago_label(at: GoTime, now: GoTime) -> String {
    if at.is_zero() {
        return String::new();
    }
    let d = now.0.signed_duration_since(at.0);
    let secs = d.num_seconds();
    if secs < 60 {
        return "just now".into();
    }
    if secs < 3600 {
        return format!("{}m ago", secs / 60);
    }
    if secs < 24 * 3600 {
        return format!("{}h ago", secs / 3600);
    }
    if secs < 7 * 24 * 3600 {
        return format!("{}d ago", secs / (24 * 3600));
    }
    let at_in: DateTime<FixedOffset> = at.0.with_timezone(now.0.offset());
    let mon = short_month(at_in.month());
    let day = at_in.day();
    if at_in.year() != now.0.year() {
        format!("{mon} {day}, {}", at_in.year())
    } else {
        let wk = short_weekday(at_in.weekday());
        format!("{wk} {mon} {day}")
    }
}

fn short_month(m: u32) -> &'static str {
    match m {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "",
    }
}

fn short_weekday(w: chrono::Weekday) -> &'static str {
    match w {
        chrono::Weekday::Mon => "Mon",
        chrono::Weekday::Tue => "Tue",
        chrono::Weekday::Wed => "Wed",
        chrono::Weekday::Thu => "Thu",
        chrono::Weekday::Fri => "Fri",
        chrono::Weekday::Sat => "Sat",
        chrono::Weekday::Sun => "Sun",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;

    fn ts(s: &str) -> GoTime {
        GoTime(DateTime::parse_from_rfc3339(s).unwrap())
    }

    #[test]
    fn ago_label_matches_go_formats() {
        let now = ts("2026-06-15T12:00:00Z");
        assert_eq!(ago_label(GoTime::zero(), now), "");
        assert_eq!(ago_label(GoTime(now.0 - TimeDelta::seconds(30)), now), "just now");
        assert_eq!(ago_label(GoTime(now.0 - TimeDelta::minutes(12)), now), "12m ago");
        assert_eq!(ago_label(GoTime(now.0 - TimeDelta::hours(5)), now), "5h ago");
        assert_eq!(ago_label(GoTime(now.0 - TimeDelta::days(3)), now), "3d ago");
        assert_eq!(ago_label(ts("2026-01-05T10:00:00Z"), now), "Mon Jan 5");
        assert_eq!(ago_label(ts("2025-12-03T10:00:00Z"), now), "Dec 3, 2025");
    }

    #[test]
    fn sort_done_goals_orders_newest_first_and_zero_last() {
        let t1 = ts("2026-06-10T10:00:00Z");
        let t2 = ts("2026-06-12T10:00:00Z");
        let mut gs = vec![
            DoneGoal { name: "zero-b".into(), at: GoTime::zero(), ..Default::default() },
            DoneGoal { name: "older".into(), at: t1, ..Default::default() },
            DoneGoal { name: "newer".into(), at: t2, ..Default::default() },
            DoneGoal { name: "zero-a".into(), at: GoTime::zero(), ..Default::default() },
        ];
        sort_done_goals(&mut gs);
        let names: Vec<&str> = gs.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, vec!["newer", "older", "zero-a", "zero-b"]);
    }
}
