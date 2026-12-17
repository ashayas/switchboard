//! Port of ui_data.go: the data a scripted interface reads (sessions, groups,
//! goals, totals, load, limits, update, view).

use crate::agent::{Agent, Snapshot};
use crate::hub::Hub;
use crate::providers::provider_or_claude;
use crate::reflect::REFLECT_LEAD;
use crate::time::{clock, GoTime};
use crate::types::{group_of, Entry, EntryKind, Limits, Meta, State};
use crate::usage::{limit_keys, limit_name, limit_provider};
use chrono::{DateTime, TimeZone, Utc};
use parking_lot::Mutex;
use sb_sys::Load;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

/// Wall groups in display order.
pub const UI_GROUPS: [&str; 8] = ["need", "work", "bg", "wait", "fail", "int", "done", "ended"];

pub const UI_LOAD_TTL: Duration = Duration::from_secs(5);

/// Go `uiViewState`.
#[derive(Clone, Default)]
pub struct UiViewState {
    pub selected: Option<Arc<Agent>>,
    pub goal: String,
    pub project: String,
    pub columns: i64,
    pub width: f64,
}

struct LoadCache {
    read: fn() -> Load,
    at: Option<DateTime<Utc>>,
    last: Load,
}

static UI_LOAD: Mutex<LoadCache> = Mutex::new(LoadCache { read: sb_sys::read_load, at: None, last: load_default() });

const fn load_default() -> Load {
    Load { load1: 0.0, load5: 0.0, load15: 0.0, cores: 0, mem_free: 0, pressure: 0, swap: String::new(), by_cpu: false, cpu_busy: 0.0 }
}

/// Replaces the load reader and clears the cache (tests).
pub fn set_ui_load_reader(read: fn() -> Load) {
    let mut c = UI_LOAD.lock();
    c.read = read;
    c.at = None;
}

/// The machine load, read at most once per UI_LOAD_TTL (and again if the clock went back).
pub fn ui_load_sample(now: DateTime<Utc>) -> Load {
    let mut c = UI_LOAD.lock();
    let stale = match c.at {
        None => true,
        Some(at) => now < at || (now - at).to_std().map(|d| d >= UI_LOAD_TTL).unwrap_or(true),
    };
    if stale {
        c.last = (c.read)();
        c.at = Some(now);
    }
    c.last.clone()
}

/// The "load" object of ui data.
pub fn ui_load_value(load: &Load) -> Value {
    json!({"overloaded": load.overloaded(), "load": load.load1, "cores": load.cores as f64, "freeMemory": load.mem_free as f64})
}

/// When a limit resets: "15:04" within a day, else "Mon 15:04", in `tz`; "" if unknown.
pub fn ui_resets_in<Tz: TimeZone>(at: Option<DateTime<Utc>>, now: DateTime<Utc>, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let Some(at) = at else { return String::new() };
    let local = at.with_timezone(tz);
    if at - now < chrono::Duration::hours(24) {
        local.format("%H:%M").to_string()
    } else {
        local.format("%a %H:%M").to_string()
    }
}

pub fn ui_resets(at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> String {
    ui_resets_in(at, now, &chrono::Local)
}

/// Go `filepath.Base` (unix semantics).
fn go_filepath_base(p: &str) -> &str {
    if p.is_empty() {
        return ".";
    }
    let trimmed = p.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/";
    }
    match trimmed.rsplit_once('/') {
        Some((_, base)) => base,
        None => trimmed,
    }
}

/// Go `projectOf` (project.go).
pub fn project_of(m: &Meta) -> String {
    let mut name = go_filepath_base(if m.repo.is_empty() { &m.cwd } else { &m.repo }).to_string();
    if !m.host.is_empty() {
        name = format!("{name} ({})", m.host);
    }
    name
}

/// Go `spend` (agent.go).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spend {
    pub known: f64,
    pub some: bool,
    pub unknowns: bool,
}

impl Spend {
    pub fn add(&mut self, snap: &Snapshot) {
        if snap.cost_unknown {
            self.unknowns = true;
            return;
        }
        self.known += snap.cost;
        self.some = true;
    }

    pub fn unknown(&self) -> bool {
        self.unknowns && !self.some
    }
}

/// Go `oneLine` (agent.go).
pub fn one_line(s: &str) -> String {
    let mut s = s.trim().to_string();
    if let Some(i) = s.find('\n') {
        s.truncate(i);
        s.push_str(" …");
    }
    let mut chars = s.chars();
    let mut prefix = String::new();
    for _ in 0..160 {
        match chars.next() {
            Some(c) => prefix.push(c),
            None => return s,
        }
    }
    if chars.next().is_some() {
        prefix.push('…');
        prefix
    } else {
        s
    }
}

/// Go `lastReply` (mcp.go).
pub fn last_reply(es: &[Entry]) -> String {
    let mut last = String::new();
    for e in es.iter().rev() {
        match e.kind {
            EntryKind::Assistant if last.is_empty() => last = e.text.clone(),
            EntryKind::User if e.text.starts_with(REFLECT_LEAD) => last.clear(),
            EntryKind::User if !last.is_empty() => return last,
            _ => {}
        }
    }
    last
}

/// Go `uiSessionRow`.
pub fn ui_session_row(h: &Hub, s: &Snapshot, key: i64, selected: bool, now: GoTime) -> Value {
    let waiting = if let Some(p) = s.pending.first() {
        format!("{} {}", p.tool, p.summary).trim().to_string()
    } else {
        String::new()
    };
    let since = if matches!(s.state, State::Working | State::Starting | State::NeedsYou) && !s.turn_from.is_zero() {
        now.sub(&s.turn_from).num_seconds() as f64
    } else {
        0.0
    };
    let goal_done = h.goal_done(&s.meta.goal);
    let host_state = h.hosts().host_state(&s.meta.host).to_string();
    json!({
        "id": s.meta.id,
        "title": s.meta.title,
        "agent": provider_or_claude(&s.meta.provider),
        "goal": s.meta.goal,
        "goalDone": goal_done,
        "folder": s.meta.cwd,
        "branch": s.branch,
        "state": s.state.to_string(),
        "activity": s.activity,
        "cost": s.cost,
        "waiting": waiting,
        "queued": s.queued.len() as f64,
        "lastReply": one_line(&last_reply(&s.entries)),
        "elapsed": since,
        "selected": selected,
        "key": key as f64,
        "host": s.meta.host,
        "hostState": host_state,
    })
}

/// Go `uiLimits` formatted in timezone `tz`.
pub fn ui_limits_in<Tz: TimeZone>(all: &BTreeMap<String, Limits>, now: DateTime<Utc>, tz: &Tz) -> Vec<Value>
where
    Tz::Offset: std::fmt::Display,
{
    let mut out = Vec::new();
    for p in limit_keys(all.keys()) {
        let Some(l) = all.get(&p) else { continue };
        if !l.has_five && !l.has_week {
            continue;
        }
        let five_resets = (!l.five_resets.is_zero()).then(|| l.five_resets.0.with_timezone(&Utc));
        let week_resets = (!l.week_resets.is_zero()).then(|| l.week_resets.0.with_timezone(&Utc));
        out.push(json!({
            "provider": limit_provider(&p),
            "account": p,
            "name": limit_name(&p),
            "five": l.five,
            "week": l.week,
            "hasFive": l.has_five,
            "hasWeek": l.has_week,
            "fiveResets": ui_resets_in(five_resets, now, tz),
            "weekResets": ui_resets_in(week_resets, now, tz),
        }));
    }
    out
}

/// Go `uiLimits`.
pub fn ui_limits(all: &BTreeMap<String, Limits>, now: DateTime<Utc>) -> Vec<Value> {
    ui_limits_in(all, now, &chrono::Local)
}

/// Go `uiData` formatted in timezone `tz`.
pub fn ui_data_in<Tz: TimeZone>(h: &Hub, vs: &UiViewState, tz: &Tz) -> Value
where
    Tz::Offset: std::fmt::Display,
{
    let now = clock::now();
    let now_utc = now.0.with_timezone(&Utc);

    struct UiSession {
        a: Arc<Agent>,
        snap: Snapshot,
        row: Value,
    }

    let mut all: Vec<UiSession> = h
        .agents()
        .into_iter()
        .map(|a| {
            let snap = a.snapshot();
            UiSession { a, snap, row: Value::Null }
        })
        .collect();

    let mut shown_idx: Vec<usize> = Vec::new();
    for g in UI_GROUPS {
        for (idx, s) in all.iter().enumerate() {
            let m = &s.snap.meta;
            if group_of(s.snap.state) == g
                && (vs.goal.is_empty() || m.goal == vs.goal)
                && (m.goal == vs.goal || !h.goal_done(&m.goal))
                && (vs.project.is_empty() || project_of(m) == vs.project)
            {
                shown_idx.push(idx);
            }
        }
    }

    let mut keys: HashMap<usize, i64> = HashMap::new();
    for (pos, &idx) in shown_idx.iter().enumerate() {
        if pos < 9 {
            keys.insert(idx, (pos + 1) as i64);
        }
    }

    for (idx, s) in all.iter_mut().enumerate() {
        let key = keys.get(&idx).copied().unwrap_or(0);
        let selected = vs.selected.as_ref().is_some_and(|sel| Arc::ptr_eq(&s.a, sel));
        s.row = ui_session_row(h, &s.snap, key, selected, now);
    }

    let mut sessions: Vec<Value> = Vec::with_capacity(shown_idx.len());
    let mut group_lists: HashMap<&'static str, Vec<Value>> = UI_GROUPS.iter().map(|&g| (g, Vec::new())).collect();
    for &idx in &shown_idx {
        let s = &all[idx];
        sessions.push(s.row.clone());
        let g = group_of(s.snap.state);
        if let Some(list) = group_lists.get_mut(g) {
            list.push(s.row.clone());
        }
    }
    // scripted uis already read the ended group as idle
    let mut groups = Map::new();
    for g in UI_GROUPS {
        let list = group_lists.remove(g).unwrap_or_default();
        let key = if g == "ended" { "idle" } else { g };
        groups.insert(key.to_string(), Value::Array(list));
    }

    let mut by_goal: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut count: HashMap<&'static str, i64> = HashMap::new();
    let mut spent = Spend::default();
    for s in &all {
        *count.entry(group_of(s.snap.state)).or_insert(0) += 1;
        spent.add(&s.snap);
        if !s.snap.meta.goal.is_empty() {
            by_goal.entry(s.snap.meta.goal.clone()).or_default().push(s.row.clone());
        }
    }
    let goals: Vec<Value> = by_goal
        .into_iter()
        .map(|(n, rows)| json!({"name": n, "done": h.goal_done(&n), "sessions": rows}))
        .collect();

    let load = ui_load_sample(now_utc);
    let ready_tag = h.update_ready();
    let version = ready_tag.strip_prefix('v').unwrap_or(&ready_tag).to_string();
    let limits_map = h.limits();
    json!({
        "sessions": sessions,
        "groups": groups,
        "goals": goals,
        "totals": {
            "need": count.get("need").copied().unwrap_or(0) as f64,
            "work": count.get("work").copied().unwrap_or(0) as f64,
            "done": count.get("done").copied().unwrap_or(0) as f64,
            "archived": h.archived().len() as f64,
            "spent": spent.known,
            "spentKnown": !spent.unknown(),
            "spentPartial": spent.unknowns && spent.some,
        },
        "load": ui_load_value(&load),
        "limits": ui_limits_in(&limits_map, now_utc, tz),
        "update": {"ready": !version.is_empty(), "version": version},
        "view": {
            "columns": vs.columns as f64,
            "width": vs.width,
            "goal": vs.goal,
            "project": vs.project,
        },
    })
}

/// Go `uiData`.
pub fn ui_data(h: &Hub, vs: &UiViewState) -> Value {
    ui_data_in(h, vs, &chrono::Local)
}

#[cfg(test)]
pub(crate) static CLOCK_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::new_id;
    use crate::types::{Pending, Queued};
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    static TEST_NOW_SECS: AtomicI64 = AtomicI64::new(0);
    static READS: AtomicUsize = AtomicUsize::new(0);

    fn pinned_clock() -> GoTime {
        GoTime::from_unix(TEST_NOW_SECS.load(Ordering::SeqCst), 0)
    }

    fn fixed_load() -> Load {
        Load { load1: 7.5, load5: 4.0, cores: 10, mem_free: 42, ..Default::default() }
    }

    fn counting_load() -> Load {
        let n = READS.fetch_add(1, Ordering::SeqCst) + 1;
        Load { load1: n as f64, cores: 8, mem_free: 50, ..Default::default() }
    }

    fn hot_load() -> Load {
        Load { load1: 30.0, cores: 8, mem_free: 5, ..Default::default() }
    }

    struct Fixture {
        _lock: parking_lot::MutexGuard<'static, ()>,
        hub: Arc<Hub>,
        now: GoTime,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            clock::set(None);
            set_ui_load_reader(sb_sys::read_load);
        }
    }

    fn ui_fixture() -> Fixture {
        let lock = CLOCK_TEST_LOCK.lock();
        let now_utc = Utc.with_ymd_and_hms(2026, 11, 26, 12, 0, 0).unwrap();
        TEST_NOW_SECS.store(now_utc.timestamp(), Ordering::SeqCst);
        clock::set(Some(pinned_clock));
        set_ui_load_reader(fixed_load);
        let hub = Hub::new(BTreeMap::new(), "");
        Fixture { _lock: lock, hub, now: GoTime::from_utc(now_utc) }
    }

    fn wall_session(h: &Arc<Hub>, mut m: Meta) -> Arc<Agent> {
        if m.id.is_empty() {
            m.id = new_id();
        }
        let a = Agent::new(Arc::downgrade(h), m);
        h.mu.lock().agents.push(a.clone());
        a
    }

    fn ui_set(a: Arc<Agent>, st: State, cost: f64) -> Arc<Agent> {
        {
            let mut i = a.mu.lock();
            i.state = st;
            i.cost = cost;
        }
        a
    }

    fn ui_ids(list: &Value) -> Vec<String> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn ui_data_session_row_has_the_list_sessions_fields_and_no_transcript() {
        let f = ui_fixture();
        let arthur = wall_session(
            &f.hub,
            Meta { title: "Arthur".into(), provider: "codex".into(), cwd: "/galaxy/earth".into(), goal: "Find the Question".into(), ..Default::default() },
        );
        {
            let mut i = arthur.mu.lock();
            i.state = State::NeedsYou;
            i.cost = 4.2;
            i.branch = "towel".into();
            i.activity = "Reading the Guide".into();
            i.turn_from = f.now.add(chrono::Duration::seconds(-75));
            i.pending = vec![Arc::new(Pending { tool: "Bash".into(), summary: "make tea".into(), ..Default::default() })];
            i.queue = vec![
                Queued { id: 1, text: "Don't panic".into(), ..Default::default() },
                Queued { id: 2, text: "Bring a towel".into(), ..Default::default() },
            ];
            i.entries = vec![
                Entry { kind: EntryKind::User, text: "What is the answer?".into(), ..Default::default() },
                Entry { kind: EntryKind::Assistant, text: "Forty-two.\nYou won't like it.".into(), ..Default::default() },
                Entry { kind: EntryKind::Tool, tool: "Bash".into(), text: "deep thought".into(), ..Default::default() },
            ];
        }

        let d = ui_data_in(&f.hub, &UiViewState { selected: Some(arthur.clone()), ..Default::default() }, &Utc);
        let got = &d["sessions"][0];
        let want = json!({
            "id": arthur.meta().id,
            "title": "Arthur",
            "agent": "codex",
            "goal": "Find the Question",
            "goalDone": false,
            "folder": "/galaxy/earth",
            "branch": "towel",
            "state": "Needs you",
            "activity": "Reading the Guide",
            "cost": 4.2,
            "waiting": "Bash make tea",
            "host": "",
            "hostState": "connected",
            "queued": 2.0,
            "lastReply": "Forty-two. …",
            "elapsed": 75.0,
            "selected": true,
            "key": 1.0,
        });
        assert_eq!(got, &want);
    }

    #[test]
    fn ui_data_elapsed_counts_only_while_a_turn_is_live() {
        let f = ui_fixture();
        for st in [State::Starting, State::Working, State::NeedsYou, State::Done, State::Background, State::Failed] {
            let a = ui_set(wall_session(&f.hub, Meta { title: st.to_string(), cwd: "/heart-of-gold".into(), ..Default::default() }), st, 0.0);
            a.mu.lock().turn_from = f.now.add(chrono::Duration::minutes(-3));
        }
        ui_set(wall_session(&f.hub, Meta { title: "Marvin".into(), cwd: "/heart-of-gold".into(), ..Default::default() }), State::Working, 0.0);
        let d = ui_data_in(&f.hub, &UiViewState::default(), &Utc);
        let mut got = BTreeMap::new();
        for row in d["sessions"].as_array().unwrap() {
            got.insert(row["title"].as_str().unwrap().to_string(), row["elapsed"].as_f64().unwrap());
        }
        let want = BTreeMap::from([
            ("Starting".into(), 180.0),
            ("Working".into(), 180.0),
            ("Needs you".into(), 180.0),
            ("Done".into(), 0.0),
            ("Background work".into(), 0.0),
            ("Failed".into(), 0.0),
            ("Marvin".into(), 0.0),
        ]);
        assert_eq!(got, want);
    }

    #[test]
    fn ui_data_lists_sessions_in_wall_order_with_groups_and_keys() {
        let f = ui_fixture();
        let zaphod = ui_set(wall_session(&f.hub, Meta { title: "Zaphod".into(), cwd: "/heart-of-gold".into(), ..Default::default() }), State::Done, 0.0);
        let ford = ui_set(wall_session(&f.hub, Meta { title: "Ford".into(), cwd: "/heart-of-gold".into(), ..Default::default() }), State::Working, 0.0);
        let trillian = ui_set(wall_session(&f.hub, Meta { title: "Trillian".into(), cwd: "/heart-of-gold".into(), ..Default::default() }), State::NeedsYou, 0.0);
        let marvin = ui_set(wall_session(&f.hub, Meta { title: "Marvin".into(), cwd: "/heart-of-gold".into(), ..Default::default() }), State::Ended, 0.0);
        let eddie = ui_set(wall_session(&f.hub, Meta { title: "Eddie".into(), cwd: "/heart-of-gold".into(), ..Default::default() }), State::Background, 0.0);
        let slarti = ui_set(wall_session(&f.hub, Meta { title: "Slartibartfast".into(), cwd: "/heart-of-gold".into(), ..Default::default() }), State::Failed, 0.0);
        let fenchurch = ui_set(wall_session(&f.hub, Meta { title: "Fenchurch".into(), cwd: "/heart-of-gold".into(), ..Default::default() }), State::Interrupted, 0.0);
        let agrajag = ui_set(wall_session(&f.hub, Meta { title: "Agrajag".into(), cwd: "/heart-of-gold".into(), ..Default::default() }), State::Waiting, 0.0);
        let starting = ui_set(wall_session(&f.hub, Meta { title: "Deep Thought".into(), cwd: "/heart-of-gold".into(), ..Default::default() }), State::Starting, 0.0);
        let mut extra = Vec::new();
        for i in 0..2 {
            extra.push(ui_set(wall_session(&f.hub, Meta { title: format!("Vogon {i}"), cwd: "/heart-of-gold".into(), ..Default::default() }), State::Ended, 0.0));
        }

        let d = ui_data_in(&f.hub, &UiViewState { selected: Some(ford.clone()), ..Default::default() }, &Utc);
        let want_order = vec![
            trillian.meta().id,
            ford.meta().id,
            starting.meta().id,
            eddie.meta().id,
            agrajag.meta().id,
            slarti.meta().id,
            fenchurch.meta().id,
            zaphod.meta().id,
            marvin.meta().id,
            extra[0].meta().id,
            extra[1].meta().id,
        ];
        assert_eq!(ui_ids(&d["sessions"]), want_order);
        for (i, row) in d["sessions"].as_array().unwrap().iter().enumerate() {
            let want_key = if i >= 9 { 0.0 } else { (i + 1) as f64 };
            assert_eq!(row["key"], json!(want_key));
            assert_eq!(row["selected"], json!(row["id"].as_str().unwrap() == ford.meta().id));
        }
        let groups = d["groups"].as_object().unwrap();
        let want_groups: [(&str, Vec<String>); 8] = [
            ("need", vec![trillian.meta().id]),
            ("work", vec![ford.meta().id, starting.meta().id]),
            ("bg", vec![eddie.meta().id]),
            ("wait", vec![agrajag.meta().id]),
            ("fail", vec![slarti.meta().id]),
            ("int", vec![fenchurch.meta().id]),
            ("done", vec![zaphod.meta().id]),
            ("idle", vec![marvin.meta().id, extra[0].meta().id, extra[1].meta().id]),
        ];
        assert_eq!(groups.len(), want_groups.len());
        for (g, want) in want_groups {
            assert_eq!(ui_ids(&groups[g]), want, "groups.{g}");
        }
    }

    #[test]
    fn ui_data_empty_wall_has_empty_lists_and_zero_totals() {
        let f = ui_fixture();
        let d = ui_data_in(&f.hub, &UiViewState::default(), &Utc);
        assert!(d["sessions"].as_array().unwrap().is_empty());
        assert!(d["goals"].as_array().unwrap().is_empty());
        assert!(d["limits"].as_array().unwrap().is_empty());
        for g in ["need", "work", "bg", "wait", "fail", "int", "done", "idle"] {
            assert!(d["groups"][g].as_array().unwrap().is_empty(), "groups.{g}");
        }
        assert_eq!(
            d["totals"],
            json!({"need": 0.0, "work": 0.0, "done": 0.0, "archived": 0.0, "spent": 0.0, "spentKnown": true, "spentPartial": false})
        );
    }

    #[test]
    fn ui_data_filters_match_the_wall_while_goals_and_totals_count_every_session() {
        let f = ui_fixture();
        let arthur = ui_set(wall_session(&f.hub, Meta { title: "Arthur".into(), cwd: "/galaxy/earth".into(), goal: "Find the Question".into(), ..Default::default() }), State::Working, 1.25);
        let ford = ui_set(wall_session(&f.hub, Meta { title: "Ford".into(), cwd: "/galaxy/betelgeuse".into(), goal: "Find the Question".into(), ..Default::default() }), State::NeedsYou, 2.0);
        let zaphod = ui_set(wall_session(&f.hub, Meta { title: "Zaphod".into(), cwd: "/galaxy/betelgeuse".into(), goal: "Steal the Heart of Gold".into(), ..Default::default() }), State::Done, 0.5);
        let marvin = ui_set(wall_session(&f.hub, Meta { title: "Marvin".into(), cwd: "/galaxy/earth".into(), ..Default::default() }), State::Done, 0.25);
        f.hub.mu.lock().done_goals.insert("Steal the Heart of Gold".into(), GoTime::now());

        let d = ui_data_in(&f.hub, &UiViewState::default(), &Utc);
        assert_eq!(ui_ids(&d["sessions"]), vec![ford.meta().id, arthur.meta().id, marvin.meta().id]);
        assert_eq!(
            ui_ids(&ui_data_in(&f.hub, &UiViewState { goal: "Find the Question".into(), ..Default::default() }, &Utc)["sessions"]),
            vec![ford.meta().id, arthur.meta().id]
        );
        assert_eq!(
            ui_ids(&ui_data_in(&f.hub, &UiViewState { goal: "Steal the Heart of Gold".into(), ..Default::default() }, &Utc)["sessions"]),
            vec![zaphod.meta().id]
        );
        assert_eq!(
            ui_ids(&ui_data_in(&f.hub, &UiViewState { project: "earth".into(), ..Default::default() }, &Utc)["sessions"]),
            vec![arthur.meta().id, marvin.meta().id]
        );
        assert_eq!(
            d["totals"],
            json!({"need": 1.0, "work": 1.0, "done": 2.0, "archived": 0.0, "spent": 4.0, "spentKnown": true, "spentPartial": false})
        );
        let goals = d["goals"].as_array().unwrap();
        assert_eq!(goals.len(), 2);
        assert_eq!(goals[0]["name"], json!("Find the Question"));
        assert_eq!(goals[0]["done"], json!(false));
        assert_eq!(ui_ids(&goals[0]["sessions"]), vec![arthur.meta().id, ford.meta().id]);
        assert_eq!(goals[1]["name"], json!("Steal the Heart of Gold"));
        assert_eq!(goals[1]["done"], json!(true));
        assert_eq!(ui_ids(&goals[1]["sessions"]), vec![zaphod.meta().id]);
        let zrow = &goals[1]["sessions"][0];
        assert_eq!(zrow["goalDone"], json!(true));
        assert_eq!(zrow["key"], json!(0.0));
    }

    #[test]
    fn ui_data_load_limits_update_and_view() {
        let f = ui_fixture();
        {
            let mut i = f.hub.mu.lock();
            i.limits = BTreeMap::from([
                ("codex".into(), Limits { week: 12.0, has_week: true, week_resets: f.now.add(chrono::Duration::hours(72)), ..Default::default() }),
                ("claude".into(), Limits { five: 64.0, week: 30.0, has_five: true, has_week: true, five_resets: f.now.add(chrono::Duration::hours(2)), ..Default::default() }),
                ("gemini".into(), Limits::default()),
            ]);
            i.update_tag = "v4.2.0".into();
        }

        let d = ui_data_in(
            &f.hub,
            &UiViewState { columns: 3, width: 1420.0, goal: "Find the Question".into(), project: "heart-of-gold".into(), ..Default::default() },
            &Utc,
        );
        assert_eq!(d["load"], json!({"overloaded": false, "load": 7.5, "cores": 10.0, "freeMemory": 42.0}));
        assert_eq!(
            d["limits"],
            json!([
                {"provider": "claude", "account": "claude", "name": "Claude", "five": 64.0, "week": 30.0, "hasFive": true, "hasWeek": true, "fiveResets": "14:00", "weekResets": ""},
                {"provider": "codex", "account": "codex", "name": "Codex", "five": 0.0, "week": 12.0, "hasFive": false, "hasWeek": true, "fiveResets": "", "weekResets": "Sun 12:00"},
            ])
        );
        assert_eq!(d["update"], json!({"ready": true, "version": "4.2.0"}));
        assert_eq!(d["view"], json!({"columns": 3.0, "width": 1420.0, "goal": "Find the Question", "project": "heart-of-gold"}));
        let keys: Vec<&str> = d.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["goals", "groups", "limits", "load", "sessions", "totals", "update", "view"]);

        f.hub.mu.lock().update_tag.clear();
        assert_eq!(ui_data_in(&f.hub, &UiViewState::default(), &Utc)["update"], json!({"ready": false, "version": ""}));
    }

    #[test]
    fn ui_data_reads_the_machine_load_at_most_once_every_five_seconds() {
        let f = ui_fixture();
        READS.store(0, Ordering::SeqCst);
        set_ui_load_reader(counting_load);
        let base = f.now.unix();
        for step in [0, 1, 4] {
            TEST_NOW_SECS.store(base + step, Ordering::SeqCst);
            ui_data_in(&f.hub, &UiViewState::default(), &Utc);
        }
        assert_eq!(READS.load(Ordering::SeqCst), 1, "read the load more than once within five seconds");
        TEST_NOW_SECS.store(base + 5, Ordering::SeqCst);
        let got = ui_data_in(&f.hub, &UiViewState::default(), &Utc);
        assert_eq!(READS.load(Ordering::SeqCst), 2);
        assert_eq!(got["load"]["load"], json!(2.0));
        set_ui_load_reader(hot_load);
        TEST_NOW_SECS.store(base + 60, Ordering::SeqCst);
        assert_eq!(ui_data_in(&f.hub, &UiViewState::default(), &Utc)["load"]["overloaded"], json!(true));
    }

    #[test]
    fn resets_read_as_a_time_or_a_weekday() {
        let now = Utc.with_ymd_and_hms(2026, 11, 26, 12, 0, 0).unwrap();
        assert_eq!(ui_resets_in(Some(now + chrono::Duration::hours(2)), now, &Utc), "14:00");
        assert_eq!(ui_resets_in(Some(now + chrono::Duration::hours(72)), now, &Utc), "Sun 12:00");
        assert_eq!(ui_resets_in(None, now, &Utc), "");
    }
}
