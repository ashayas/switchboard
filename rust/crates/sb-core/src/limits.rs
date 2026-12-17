//! Usage-limit stops: parsing a provider's "you've hit your limit" text into a reset time,
//! and the wait/resume bookkeeping around it. Port of limit.go.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chrono::{DateTime, Datelike, Days, FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Timelike, Utc};
use regex::Regex;

use crate::agent::{Agent, AgentInner};
use crate::hub::Hub;
use crate::time::{clock, GoTime};
use crate::types::{Cue, Entry, EntryKind, State};

/// Sent to a waiting session once its limit has reset.
pub const LIMIT_NOTE: &str = "[switchboard] Your usage limit has reset. Carry on where you left off.";

/// Wait this long past the stated reset before resuming.
pub const LIMIT_BUFFER: Duration = Duration::from_secs(60);
/// With no reset time in the text, retry after this long.
pub const LIMIT_RETRY: Duration = Duration::from_secs(60 * 60);
/// How often the hub looks for waiting sessions that are due.
pub const LIMIT_TICK: Duration = Duration::from_secs(30);

fn limit_hit() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)you['’]ve hit your [^·\n]*limit").unwrap())
}

fn limit_at() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)resets\s+(?:([a-z]{3,9})\.?\s+(\d{1,2}),?\s+at\s+)?(\d{1,2})(?::(\d{2}))?\s*(am|pm)(?:\s*\(([^)]+)\))?",
        )
        .unwrap()
    })
}

/// Resolves a wall-clock time in `z` the way Go's `time.Date` does: an ambiguous time takes
/// the earlier instant, a time in a DST gap is read with the offset in force before the gap.
pub(crate) fn resolve_local<Z: TimeZone>(z: &Z, naive: NaiveDateTime) -> DateTime<Z> {
    if let Some(t) = z.from_local_datetime(&naive).earliest() {
        return t;
    }
    let before = naive - chrono::Duration::hours(1);
    match z.from_local_datetime(&before).earliest() {
        Some(t) => t + chrono::Duration::hours(1),
        None => z.from_utc_datetime(&naive),
    }
}

/// Go's `Time.AddDate`: adds years, months and days to the wall clock in `t`'s zone and
/// normalizes overflow (Oct 31 + 1 month = Dec 1).
pub(crate) fn add_date<Z: TimeZone>(t: &DateTime<Z>, years: i32, months: i32, days: i64) -> DateTime<Z> {
    let l = t.naive_local();
    let total = l.year() * 12 + l.month0() as i32 + years * 12 + months;
    let (y, m0) = (total.div_euclid(12), total.rem_euclid(12) as u32);
    let first = NaiveDate::from_ymd_opt(y, m0 + 1, 1).expect("valid month");
    let offset = l.day() as i64 - 1 + days;
    let date = if offset >= 0 {
        first.checked_add_days(Days::new(offset as u64))
    } else {
        first.checked_sub_days(Days::new((-offset) as u64))
    }
    .expect("date in range");
    resolve_local(&t.timezone(), date.and_time(l.time()))
}

fn month_number(name: &str) -> Option<u32> {
    if name.len() < 3 || !name.is_ascii() {
        return None;
    }
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let abbr = name[..3].to_ascii_lowercase();
    MONTHS.iter().position(|m| *m == abbr).map(|i| i as u32 + 1)
}

/// What a limit text's reset time parses to, before it is placed in a zone.
struct ResetParts {
    hour: u32,
    minute: u32,
    /// month and day when the text names a date
    date: Option<(Option<u32>, u32)>,
}

fn reset_in<Z: TimeZone, N: TimeZone>(z: &Z, now: &DateTime<N>, p: &ResetParts) -> Option<DateTime<FixedOffset>> {
    let local = now.with_timezone(z);
    let at_time = chrono::NaiveTime::from_hms_opt(p.hour, p.minute, 0)?;
    match p.date {
        None => {
            let mut at = resolve_local(z, local.date_naive().and_time(at_time));
            if at <= *now {
                at = add_date(&at, 0, 0, 1);
            }
            Some(at.fixed_offset())
        }
        Some((mon, day)) => {
            let mon = mon?;
            if !(1..=31).contains(&day) {
                return None;
            }
            // time.Date normalizes an out-of-range day (Feb 31 = Mar 3).
            let first = NaiveDate::from_ymd_opt(local.year(), mon, 1)?;
            let date = first.checked_add_days(Days::new(day as u64 - 1))?;
            let mut at = resolve_local(z, date.and_time(at_time));
            if at < add_date(now, 0, -6, 0) {
                at = add_date(&at, 1, 0, 0);
            }
            Some(at.fixed_offset())
        }
    }
}

/// Reads a usage-limit error. The bool says whether `text` is a limit error at all; the time
/// is when the limit resets, or `None` when the text gives no time Switchboard can read.
pub fn limit_reset<N: TimeZone>(text: &str, now: &DateTime<N>) -> (Option<DateTime<FixedOffset>>, bool) {
    if !limit_hit().is_match(text) {
        return (None, false);
    }
    let Some(m) = limit_at().captures(text) else {
        return (None, true);
    };
    let g = |i: usize| m.get(i).map(|x| x.as_str()).unwrap_or("");
    let hour: u32 = g(3).parse().unwrap_or(0);
    let minute: u32 = if g(4).is_empty() { 0 } else { g(4).parse().unwrap_or(0) };
    if !(1..=12).contains(&hour) || minute > 59 {
        return (None, true);
    }
    let mut hour = hour % 12;
    if g(5).eq_ignore_ascii_case("pm") {
        hour += 12;
    }
    let date = if g(1).is_empty() {
        None
    } else {
        Some((month_number(g(1)), g(2).parse().unwrap_or(0)))
    };
    let parts = ResetParts { hour, minute, date };
    let zone = g(6).trim();
    let at = match (!zone.is_empty()).then(|| zone.parse::<chrono_tz::Tz>().ok()).flatten() {
        Some(tz) => reset_in(&tz, now, &parts),
        None => reset_in(&now.timezone(), now, &parts),
    };
    (at, true)
}

/// When a session that hit a limit should be resumed: a minute after the reset, or an hour
/// from now when the text gives no time. `None` when the text is not a limit error.
pub fn limit_resume_at<N: TimeZone>(text: &str, now: &DateTime<N>) -> Option<DateTime<FixedOffset>> {
    match limit_reset(text, now) {
        (_, false) => None,
        (None, true) => Some((now.clone() + chrono::Duration::from_std(LIMIT_RETRY).unwrap()).fixed_offset()),
        (Some(at), true) => Some(at + chrono::Duration::from_std(LIMIT_BUFFER).unwrap()),
    }
}

/// "6:31pm" today, otherwise "Tue Nov 24 6:31pm", in `now`'s zone.
pub fn resume_label<A: TimeZone, N: TimeZone>(at: &DateTime<A>, now: &DateTime<N>) -> String {
    let at = at.with_timezone(&now.timezone());
    let hm = format!("{}:{:02}{}", at.hour12().1, at.minute(), if at.hour12().0 { "pm" } else { "am" });
    if at.date_naive() == now.date_naive() {
        return hm;
    }
    format!("{} {}", at.naive_local().format("%a %b %-d"), hm)
}

/// The earliest of `items` that is waiting and due at `now`. `item` gives each one's
/// (is waiting, resume at). Port of dueWaiting over any list of sessions.
pub fn due_waiting<T, F>(items: &[T], now: DateTime<Utc>, mut item: F) -> Option<&T>
where
    F: FnMut(&T) -> (bool, DateTime<Utc>),
{
    let mut best: Option<(&T, DateTime<Utc>)> = None;
    for a in items {
        let (waiting, at) = item(a);
        if !waiting || at > now {
            continue;
        }
        if best.as_ref().map_or(true, |(_, b)| at < *b) {
            best = Some((a, at));
        }
    }
    best.map(|(a, _)| a)
}

/// The earliest of `agents` that is in [`State::Waiting`] and due at `now`.
/// Port of Go `dueWaiting(agents, now)`.
pub fn due_waiting_agents(agents: &[Arc<Agent>], now: GoTime) -> Option<Arc<Agent>> {
    let mut best: Option<(Arc<Agent>, GoTime)> = None;
    for a in agents {
        let (st, at) = {
            let i = a.mu.lock();
            (i.state, i.meta.resume_at)
        };
        if st != State::Waiting || at.after(&now) {
            continue;
        }
        if best.as_ref().map_or(true, |(_, b)| at.before(b)) {
            best = Some((a.clone(), at));
        }
    }
    best.map(|(a, _)| a)
}

impl AgentInner {
    /// Go `Agent.waitLimit(errText, at)`, with `a.mu` held.
    pub fn wait_limit(&mut self, a: &Arc<Agent>, err_text: &str, at: GoTime) {
        self.add_entry(Entry { kind: EntryKind::Error, text: err_text.to_string(), ..Default::default() });
        if !self.queue.is_empty() || !self.unread.is_empty() {
            self.state = State::Done;
            self.activity.clear();
            self.station.clear();
            self.turn.clear();
            self.clear_subs();
            let a2 = a.clone();
            std::thread::spawn(move || a2.flush_queued());
            return;
        }
        self.state = State::Waiting;
        self.meta.resume_at = at;
        self.activity.clear();
        self.pending.clear();
        self.station.clear();
        self.turn.clear();
        self.clear_subs();
        if let Some(h) = a.hub() {
            let a2 = a.clone();
            std::thread::spawn(move || h.waiting(&a2, at));
        }
    }
}

impl Agent {
    /// Go `Agent.resumeLimit()`: if still waiting, sends `LIMIT_NOTE` from "switchboard".
    pub fn resume_limit(self: &Arc<Self>) {
        let waiting = self.mu.lock().state == State::Waiting;
        if waiting {
            self.send_from(LIMIT_NOTE, "switchboard");
        }
    }

    /// Go `Agent.ResumeNow()`: user overrides the wait early.
    pub fn resume_now(self: &Arc<Self>) {
        let waiting = self.mu.lock().state == State::Waiting;
        if waiting {
            self.resume_limit();
        }
    }

    /// Go `Agent.CancelWait()`: leaves a waiting session in `State::Done` with no resume time.
    pub fn cancel_wait(self: &Arc<Self>) {
        let waiting = {
            let mut i = self.mu.lock();
            if i.state == State::Waiting {
                i.state = State::Done;
                i.meta.resume_at = GoTime::zero();
                true
            } else {
                false
            }
        };
        if waiting {
            self.changed();
        }
    }
}

impl Hub {
    /// Go `Hub.waiting(a, at)`: fires the `limit-hit` script event and cues views.
    pub fn waiting(self: &Arc<Self>, a: &Arc<Agent>, at: GoTime) {
        let now = clock::now();
        let label = resume_label(&at.0, &now.0);
        let mut extra = serde_json::Map::new();
        extra.insert("resumes-at".into(), label.into());
        self.scripts().event("limit-hit", Some(a), Some(extra));
        if Arc::ptr_eq(a, &self.dispatcher) {
            return;
        }
        self.each(|v| v.cue(a, Cue::Done));
    }

    /// Go `Hub.resumeDue(now)`: one earliest due waiting session per calm host.
    pub fn resume_due(&self, now: GoTime) -> Vec<Arc<Agent>> {
        let mut by_host: BTreeMap<String, Vec<Arc<Agent>>> = BTreeMap::new();
        let mut all = self.agents();
        all.push(self.dispatcher.clone());
        for a in all {
            let on = a.meta().host;
            by_host.entry(on).or_default().push(a);
        }
        let mut out = Vec::new();
        for (on, list) in by_host {
            let Some(a) = due_waiting_agents(&list, now) else { continue };
            if on.is_empty() && !crate::ui_data::ui_load_sample(now.0.with_timezone(&Utc)).calm() {
                continue;
            }
            out.push(a);
        }
        out
    }

    /// Go `Hub.watchLimits()`: polls every `LIMIT_TICK` and resumes due sessions.
    pub fn watch_limits(self: &Arc<Self>) {
        let h = Arc::downgrade(self);
        std::thread::spawn(move || loop {
            std::thread::sleep(LIMIT_TICK);
            let Some(hub) = h.upgrade() else { return };
            for a in hub.resume_due(clock::now()) {
                hub.scripts().event("limit-reset", Some(&a), None);
                std::thread::spawn(move || a.resume_limit());
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::America::Vancouver;

    fn van(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<chrono_tz::Tz> {
        Vancouver.with_ymd_and_hms(y, mo, d, h, mi, 0).unwrap()
    }

    #[test]
    fn a_limit_error_gives_its_reset_time() {
        let afternoon = van(2026, 11, 23, 15, 0);
        let evening = van(2026, 11, 23, 19, 0);
        let october = van(2026, 10, 25, 9, 0);
        let december = van(2026, 12, 30, 9, 0);
        let cases: Vec<(&str, &str, DateTime<chrono_tz::Tz>, bool, Option<DateTime<Utc>>)> = vec![
            ("org spend limit with a 5-hour reset",
             "You've hit your org's monthly spend limit · run /usage-credits to ask your admin for a higher limit · your 5-hour limit resets 6:30pm (America/Vancouver)",
             afternoon, true, Some(van(2026, 11, 23, 18, 30).with_timezone(&Utc))),
            ("hour with no minutes",
             "You've hit your org's monthly spend limit · run /usage-credits to ask your admin for a higher limit · your weekly limit resets 10pm (America/Vancouver)",
             afternoon, true, Some(van(2026, 11, 23, 22, 0).with_timezone(&Utc))),
            ("a time already past today means tomorrow",
             "You've hit your session limit · resets 6:40pm (America/Vancouver)",
             evening, true, Some(van(2026, 11, 24, 18, 40).with_timezone(&Utc))),
            ("a date and a time",
             "You've hit your individual spend limit · ask your admin for a higher limit · your weekly limit resets Oct 30 at 7pm (America/Vancouver)",
             october, true, Some(van(2026, 10, 30, 19, 0).with_timezone(&Utc))),
            ("a date early next year",
             "You've hit your weekly limit · resets Jan 2 at 7am (America/Vancouver)",
             december, true, Some(van(2027, 1, 2, 7, 0).with_timezone(&Utc))),
            ("another zone",
             "You've hit your 5-hour limit · resets 1am (UTC)",
             afternoon, true, Some(Utc.with_ymd_and_hms(2026, 11, 24, 1, 0, 0).unwrap())),
            ("a limit with no time", "You've hit your usage limit", afternoon, true, None),
            ("some other error", "API Error: 500 Internal server error", afternoon, false, None),
        ];
        for (name, text, now, limit, want) in cases {
            let (got, is) = limit_reset(text, &now);
            assert_eq!(is, limit, "{name}: limit");
            assert_eq!(got.map(|t| t.with_timezone(&Utc)), want, "{name}: reset");
        }
    }

    #[test]
    fn a_session_resumes_a_minute_after_the_reset_or_an_hour_later_with_no_time() {
        let now = van(2026, 11, 23, 15, 0);
        let at = limit_resume_at("You've hit your 5-hour limit · resets 6:30pm (America/Vancouver)", &now);
        assert_eq!(at, Some(van(2026, 11, 23, 18, 31).fixed_offset()), "want 18:31");
        let at = limit_resume_at("You've hit your usage limit", &now);
        assert_eq!(at, Some((now + chrono::Duration::hours(1)).fixed_offset()), "want an hour from now");
        assert!(limit_resume_at("The turn failed.", &now).is_none(), "an ordinary error must not wait");
    }

    #[test]
    fn resume_label_gives_the_day_only_when_it_is_not_today() {
        let now = van(2026, 11, 23, 15, 0);
        assert_eq!(resume_label(&van(2026, 11, 23, 18, 31), &now), "6:31pm");
        assert_eq!(resume_label(&van(2026, 11, 24, 9, 5), &now), "Tue Nov 24 9:05am");
    }

    #[test]
    fn the_earliest_due_session_resumes_first() {
        let now = Utc::now();
        let m = chrono::Duration::minutes;
        let items = [(true, now - m(1)), (true, now - m(60)), (true, now + m(60)), (false, now - m(120))];
        let got = due_waiting(&items, now, |x| *x);
        assert_eq!(got, Some(&items[1]), "did not pick the earliest due session");
        assert_eq!(due_waiting(&items[2..], now, |x| *x), None, "picked a session that is not due or not waiting");
    }

    #[test]
    fn add_date_normalizes_like_go() {
        let t = Utc.with_ymd_and_hms(2026, 8, 31, 12, 0, 0).unwrap();
        assert_eq!(add_date(&t, 0, -6, 0), Utc.with_ymd_and_hms(2026, 3, 3, 12, 0, 0).unwrap());
        assert_eq!(add_date(&t, 0, 0, 1), Utc.with_ymd_and_hms(2026, 9, 1, 12, 0, 0).unwrap());
    }

    // Port of limit_test.go TestAClaudeLimitStopWaitsAndResumesAfterTheReset (wait & due check;
    // deliver/send is owned by core-A).
    #[test]
    fn a_claude_limit_stop_waits_and_resumes_after_the_reset() {
        let now = van(2026, 11, 23, 15, 0);
        let h = Hub::new(Default::default(), "");
        let a = Agent::new(Arc::downgrade(&h), crate::types::Meta { id: "a".into(), title: "Arthur".into(), ..Default::default() });
        a.mu.lock().state = State::Working;
        let text = "You've hit your org's monthly spend limit · run /usage-credits to ask your admin for a higher limit · your 5-hour limit resets 6:30pm (America/Vancouver)";
        let at = limit_resume_at(text, &now).unwrap();
        a.event(|i| {
            i.wait_limit(&a, text, GoTime(at));
            true
        });
        let s = a.snapshot();
        let want = GoTime(van(2026, 11, 23, 18, 31).fixed_offset());
        assert_eq!(s.state, State::Waiting);
        assert_eq!(s.meta.resume_at, want);
        assert!(resume_label(&s.meta.resume_at.0, &now).contains("6:31pm"));
        assert!(due_waiting_agents(&[a.clone()], want.add(chrono::Duration::seconds(-1))).is_none(), "resumed before the reset");
        let due = due_waiting_agents(&[a.clone()], want).expect("not due at its resume time");
        assert!(Arc::ptr_eq(&due, &a));
    }

    // Port of limit_test.go TestTheEarliestDueSessionResumesFirst (over Hub agents).
    #[test]
    fn the_earliest_due_agent_resumes_first() {
        let h = Hub::new(Default::default(), "");
        let now = GoTime::now();
        let mk = |id: &str, st: State, dt: chrono::Duration| {
            let a = Agent::new(Arc::downgrade(&h), crate::types::Meta { id: id.into(), ..Default::default() });
            {
                let mut i = a.mu.lock();
                i.state = st;
                i.meta.resume_at = now.add(dt);
            }
            h.mu.lock().agents.push(a.clone());
            a
        };
        let later = mk("later", State::Waiting, chrono::Duration::minutes(-1));
        let first = mk("first", State::Waiting, chrono::Duration::hours(-1));
        mk("future", State::Waiting, chrono::Duration::hours(1));
        mk("done", State::Done, chrono::Duration::hours(-2));
        let got = due_waiting_agents(&[later, first.clone()], now).expect("earliest due");
        assert!(Arc::ptr_eq(&got, &first));
        let agents = h.agents();
        assert!(due_waiting_agents(&agents[2..], now).is_none());
    }

    // Port of limit_test.go TestCancellingAWaitLeavesTheSessionReady.
    #[test]
    fn cancelling_a_wait_leaves_the_session_ready() {
        let h = Hub::new(Default::default(), "");
        let a = Agent::new(Arc::downgrade(&h), crate::types::Meta { id: "a".into(), ..Default::default() });
        let at = GoTime(limit_resume_at("You've hit your usage limit", &Utc::now()).unwrap());
        a.event(|i| {
            i.wait_limit(&a, "You've hit your usage limit", at);
            true
        });
        assert_eq!(a.snapshot().state, State::Waiting);
        a.cancel_wait();
        let s = a.snapshot();
        assert_eq!(s.state, State::Done);
        assert!(s.meta.resume_at.is_zero());
    }

    // Port of limit_test.go TestAWaitingSessionIsStillWaitingAfterARestart.
    #[test]
    fn a_waiting_session_is_still_waiting_after_a_restart() {
        let a = Agent::detached(crate::types::Meta { id: "w".into(), ..Default::default() });
        a.mu.lock().state = State::Waiting;
        let last = a.mu.lock().last_state();
        assert_eq!(crate::agent::restored_state(&last), State::Waiting, "Waiting does not survive a restart");
    }
}
