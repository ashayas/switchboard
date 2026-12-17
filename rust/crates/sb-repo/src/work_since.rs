//! Time-window work summary logic (port of `work_since.go`).
use crate::{clip_runes, one_line, Cmd, Direct, Local, Runner};
use anyhow::{bail, Result};
use chrono::{DateTime, Datelike, Duration, Local as ChronoLocal, NaiveDate, TimeZone, Utc, Weekday};
use serde::Deserialize;
use std::fmt::Write as _;

pub const REFLECT_LEAD: &str = "[switchboard] This session is ending.";
pub const MAX_COMMITS: usize = 15;

pub fn parse_when<T: TimeZone>(
    s: &str,
    now: DateTime<T>,
) -> Result<(DateTime<T>, Option<DateTime<T>>)> {
    let w = s.trim().to_lowercase();
    let w = w.strip_prefix("last ").unwrap_or(&w);
    let today = now.date_naive();
    let day = |date: NaiveDate| -> Result<_> {
        let at = now
            .timezone()
            .from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
            .single()
            .ok_or_else(|| anyhow::anyhow!("ambiguous local midnight"))?;
        let end = now
            .timezone()
            .from_local_datetime(&(date + Duration::days(1)).and_hms_opt(0, 0, 0).unwrap())
            .single()
            .ok_or_else(|| anyhow::anyhow!("ambiguous local midnight"))?;
        Ok((at, Some(end)))
    };
    match w {
        "today" => return day(today),
        "yesterday" => {
            return day(
                today
                    - Duration::days(match today.weekday() {
                        Weekday::Mon => 3,
                        Weekday::Sun => 2,
                        _ => 1,
                    }),
            )
        }
        "now" => return Ok((now, None)),
        _ => {}
    }
    let names = [
        ("sunday", "sun", Weekday::Sun),
        ("monday", "mon", Weekday::Mon),
        ("tuesday", "tue", Weekday::Tue),
        ("wednesday", "wed", Weekday::Wed),
        ("thursday", "thu", Weekday::Thu),
        ("friday", "fri", Weekday::Fri),
        ("saturday", "sat", Weekday::Sat),
    ];
    if let Some((_, _, wd)) = names.iter().find(|(a, b, _)| w == *a || w == *b) {
        let back = (today.weekday().num_days_from_sunday() + 7 - wd.num_days_from_sunday()) % 7;
        return day(today - Duration::days(if back == 0 { 7 } else { back } as i64));
    }
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Ok((t.with_timezone(&now.timezone()), None));
    }
    if let Ok(d) = NaiveDate::parse_from_str(w, "%Y-%m-%d") {
        return day(d);
    }
    bail!("{s:?} is not a time: use RFC3339, a date like 2026-12-04, today, yesterday or a weekday name")
}

pub fn work_window<T: TimeZone>(
    since: &str,
    until: &str,
    now: DateTime<T>,
) -> Result<(DateTime<T>, DateTime<T>)> {
    let (from, end) = parse_when(since, now.clone())?;
    let to = if !until.trim().is_empty() {
        let (at, end) = parse_when(until, now)?;
        end.unwrap_or(at)
    } else if since.trim().eq_ignore_ascii_case("yesterday") {
        end.unwrap()
    } else {
        now
    };
    if from >= to {
        bail!(
            "the window from {} to {} is empty",
            from.to_rfc3339(),
            to.to_rfc3339()
        )
    }
    Ok((from, to))
}

pub fn in_window<T: TimeZone>(t: &DateTime<T>, from: &DateTime<T>, to: &DateTime<T>) -> bool {
    t >= from && t < to
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkSession {
    pub title: String,
    pub folder: String,
    pub branch: String,
    pub operator: String,
    pub goal: String,
    pub state: String,
    pub reply: String,
    pub outcome: String,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkQuestion {
    pub session: String,
    pub ask: String,
    pub answer: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkRepo {
    pub path: String,
    pub host: String,
    pub key: String,
    pub sessions: Vec<WorkSession>,
    pub questions: Vec<WorkQuestion>,
    pub commits: Vec<String>,
    pub prs: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowEntryKind {
    User,
    Assistant,
    Tool,
    Other,
}

#[derive(Clone, Debug, Default)]
pub struct WindowQuestion {
    pub question: String,
}

#[derive(Clone, Debug)]
pub struct WindowEntry<T: TimeZone = Utc> {
    pub kind: WindowEntryKind,
    pub text: String,
    pub detail: String,
    pub questions: Vec<WindowQuestion>,
    pub at: Option<DateTime<T>>,
}

#[derive(Clone, Debug)]
pub struct WindowSnapshot<T: TimeZone = Utc> {
    pub state: String,
    pub busy: bool,
    pub title: String,
    pub host: String,
    pub cwd: String,
    pub repo: String,
    pub branch: String,
    pub work_branch: String,
    pub goal: String,
    pub created: Option<DateTime<T>>,
    pub entries: Vec<WindowEntry<T>>,
}

/// Go `chosen(detail string) string`: extracts all `"="([^"]*)"` values joined by `"; "`.
pub fn chosen(detail: &str) -> String {
    let mut out = Vec::new();
    let mut rest = detail;
    while let Some(i) = rest.find("\"=\"") {
        let after = &rest[i + 3..];
        let Some(end) = after.find('"') else {
            break;
        };
        out.push(&after[..end]);
        rest = &after[end + 1..];
    }
    if out.is_empty() {
        detail.to_owned()
    } else {
        out.join("; ")
    }
}

/// Go `windowWork(s Snapshot, from, to time.Time) (workSession, []workQuestion, bool)`.
pub fn window_work<T: TimeZone>(
    s: &WindowSnapshot<T>,
    from: &DateTime<T>,
    to: &DateTime<T>,
    short_path_on: impl Fn(&str, &str) -> String,
) -> Option<(WorkSession, Vec<WorkQuestion>)> {
    let started = s.created.as_ref().is_some_and(|t| in_window(t, from, to));
    let mut worked = false;
    let mut after = false;
    let mut reply = String::new();
    let mut qs = Vec::new();

    for e in &s.entries {
        match &e.at {
            None => {
                if !started {
                    continue;
                }
            }
            Some(at) => {
                if at >= to {
                    after = true;
                }
                if !in_window(at, from, to) {
                    continue;
                }
            }
        }
        worked = true;
        match e.kind {
            WindowEntryKind::Assistant => reply = e.text.clone(),
            WindowEntryKind::User if e.text.starts_with(REFLECT_LEAD) => reply.clear(),
            WindowEntryKind::Tool if !e.questions.is_empty() && !e.detail.is_empty() => {
                let mut ask = e.questions[0].question.clone();
                if e.questions.len() > 1 {
                    ask = format!("{ask} (+{} more)", e.questions.len() - 1);
                }
                qs.push(WorkQuestion {
                    session: s.title.clone(),
                    ask: clip_runes(&one_line(&ask), 120),
                    answer: clip_runes(&one_line(&chosen(&e.detail)), 120),
                });
            }
            _ => {}
        }
    }

    if !started && !worked {
        return None;
    }

    let branch = if !s.branch.is_empty() {
        s.branch.clone()
    } else {
        s.work_branch.clone()
    };
    let mut ws = WorkSession {
        title: s.title.clone(),
        branch,
        goal: s.goal.clone(),
        reply: clip_runes(&one_line(&reply), 240),
        ..Default::default()
    };
    if started {
        ws.tags.push("started".into());
    }
    if worked && !after && !s.busy {
        ws.tags.push("finished".into());
    } else if worked {
        ws.tags.push("worked in".into());
    }
    if !after && !(s.state == "Done" && ws.tags.iter().any(|t| t == "finished")) {
        ws.state = s.state.clone();
    }
    let root = if s.repo.is_empty() { &s.cwd } else { &s.repo };
    if s.cwd != *root {
        ws.folder = short_path_on(&s.host, &s.cwd);
    }
    Some((ws, qs))
}

/// Go `userCommits(dir string, from, to time.Time) []string`.
pub fn user_commits<R: Runner, T: TimeZone>(
    direct: &Direct<R>,
    dir: &str,
    from: &DateTime<T>,
    to: &DateTime<T>,
) -> Vec<String> {
    let Ok(email) = direct.git(dir, &["config", "user.email"]) else {
        return vec![];
    };
    let email = email.trim();
    if email.is_empty() {
        return vec![];
    }
    let author = format!("--author={email}");
    let since = format!("--since={}", from.to_rfc3339());
    let until = format!("--until={}", to.to_rfc3339());
    let limit = (MAX_COMMITS + 1).to_string();
    let Ok(out) = direct.git(
        dir,
        &[
            "log",
            "--all",
            "--no-merges",
            &author,
            &since,
            &until,
            "--format=%h %s",
            "-n",
            &limit,
        ],
    ) else {
        return vec![];
    };
    let mut lines: Vec<String> = out
        .trim()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| clip_runes(l, 100))
        .collect();
    if lines.len() > MAX_COMMITS {
        lines.truncate(MAX_COMMITS);
        lines.push("and more".into());
    }
    lines
}

/// Go `userPRs(dir string, from, to time.Time) []string`.
pub fn user_prs<T: TimeZone>(dir: &str, from: &DateTime<T>, to: &DateTime<T>) -> Vec<String> {
    let search = format!("updated:>={}", from.with_timezone(&Utc).format("%Y-%m-%d"));
    let Ok(r) = Local.run(Cmd {
        argv: vec![
            "gh".into(),
            "pr".into(),
            "list".into(),
            "--author".into(),
            "@me".into(),
            "--state".into(),
            "all".into(),
            "--limit".into(),
            "30".into(),
            "--search".into(),
            search,
            "--json".into(),
            "number,title,createdAt,mergedAt".into(),
        ],
        dir: dir.to_owned(),
        timeout: std::time::Duration::from_secs(5),
        ..Default::default()
    }) else {
        return vec![];
    };
    if r.code != 0 {
        return vec![];
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct PrRow {
        number: i64,
        #[serde(default)]
        title: String,
        #[serde(default)]
        created_at: Option<String>,
        #[serde(default)]
        merged_at: Option<String>,
    }
    let Ok(prs) = serde_json::from_slice::<Vec<PrRow>>(&r.out) else {
        return vec![];
    };
    let from_utc = from.with_timezone(&Utc);
    let to_utc = to.with_timezone(&Utc);
    let mut lines = Vec::new();
    for p in prs {
        let mut what = Vec::new();
        if let Some(ts) = p.created_at.as_deref().filter(|s| !s.is_empty()) {
            if let Ok(dt) = DateTime::parse_from_rfc3339(ts) {
                if in_window(&dt.with_timezone(&Utc), &from_utc, &to_utc) {
                    what.push("opened");
                }
            }
        }
        if let Some(ts) = p.merged_at.as_deref().filter(|s| !s.is_empty()) {
            if let Ok(dt) = DateTime::parse_from_rfc3339(ts) {
                if in_window(&dt.with_timezone(&Utc), &from_utc, &to_utc) {
                    what.push("merged");
                }
            }
        }
        if !what.is_empty() {
            lines.push(format!(
                "#{} {}: {}",
                p.number,
                what.join(" and "),
                clip_runes(&p.title, 100)
            ));
        }
    }
    lines
}

/// Format the compact text report returned by `work_since` (Go `Hub.workSince` rendering).
pub fn format_work_since<T: TimeZone>(
    from: &DateTime<T>,
    to: &DateTime<T>,
    opened_goals: &[String],
    closed_goals: &[String],
    repos: &[WorkRepo],
    short_path_on: impl Fn(&str, &str) -> String,
) -> String {
    let mut b = String::new();
    let _ = writeln!(
        b,
        "Window {} to {}, local time.",
        from.with_timezone(&ChronoLocal).format("%a %-d %b %H:%M"),
        to.with_timezone(&ChronoLocal).format("%a %-d %b %H:%M"),
    );
    if !opened_goals.is_empty() {
        let _ = writeln!(b, "Goals opened: {}", opened_goals.join(", "));
    }
    if !closed_goals.is_empty() {
        let _ = writeln!(b, "Goals closed: {}", closed_goals.join(", "));
    }
    let mut empty = opened_goals.is_empty() && closed_goals.is_empty();
    for r in repos {
        if r.sessions.is_empty()
            && r.questions.is_empty()
            && r.commits.is_empty()
            && r.prs.is_empty()
        {
            continue;
        }
        let short = short_path_on(&r.host, &r.path);
        let mut name = if short.is_empty() {
            r.key.clone()
        } else {
            short
        };
        if !r.host.is_empty() {
            name.push_str(" on ");
            name.push_str(&r.host);
        }
        let _ = writeln!(b, "\n{name}");
        for s in &r.sessions {
            empty = false;
            let mut parts = vec![format!("{} [{}]", s.title, s.tags.join(", "))];
            for (k, v) in [
                ("folder", &s.folder),
                ("branch", &s.branch),
                ("operator", &s.operator),
                ("goal", &s.goal),
                ("state", &s.state),
            ] {
                if !v.is_empty() {
                    parts.push(format!("{k} {v}"));
                }
            }
            b.push_str("- ");
            b.push_str(&parts.join(", "));
            if !s.reply.is_empty() {
                let _ = write!(b, "\n  reply: {}", s.reply);
            }
            if !s.outcome.is_empty() {
                let _ = write!(b, "\n  outcome: {}", s.outcome);
            }
            b.push('\n');
        }
        for q in &r.questions {
            let _ = writeln!(b, "- answered in {}: {} -> {}", q.session, q.ask, q.answer);
        }
        if !r.commits.is_empty() {
            empty = false;
            let _ = writeln!(b, "commits:\n  {}", r.commits.join("\n  "));
        }
        if !r.prs.is_empty() {
            let _ = writeln!(b, "pull requests:\n  {}", r.prs.join("\n  "));
        }
    }
    if empty {
        b.push_str("Nothing recorded in this window.\n");
    }
    b.trim().to_owned()
}
