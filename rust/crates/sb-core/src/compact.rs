//! Port of compact.go: compact an idle dispatcher before its prompt cache expires.

use parking_lot::RwLock;
use std::time::Duration;

pub const IDLE_COMPACT_AFTER: Duration = Duration::from_secs(50 * 60);
pub const IDLE_COMPACT_MIN_CONTEXT: i64 = 50_000;
pub const IDLE_COMPACT_TICK: Duration = Duration::from_secs(30);
pub const CACHE_TTL: Duration = Duration::from_secs(3600);
/// The cache timer starts at the turn's last request, which can be minutes before turn end.
pub const COMPACT_DEADLINE: Duration = Duration::from_secs(3600 - 5 * 60);

static COMPACT_AFTER: RwLock<Duration> = RwLock::new(IDLE_COMPACT_AFTER);

pub fn compact_after() -> Duration {
    *COMPACT_AFTER.read()
}

pub fn idle_compact_due(idle: Duration, ctx: i64, workers_busy: bool, compacted: bool) -> bool {
    !compacted && !workers_busy && ctx > IDLE_COMPACT_MIN_CONTEXT && idle >= compact_after() && idle < COMPACT_DEADLINE
}

/// Reads SWITCHBOARD_IDLE_COMPACT_AFTER (a Go duration such as "90s" or "2m").
pub fn set_compact_after() {
    if let Ok(v) = std::env::var("SWITCHBOARD_IDLE_COMPACT_AFTER") {
        if let Some(d) = parse_go_duration(&v) {
            if !d.is_zero() {
                *COMPACT_AFTER.write() = d;
            }
        }
    }
}

/// A subset of Go's time.ParseDuration: non-negative sums of `<number><unit>`
/// with units ns, us, µs, ms, s, m, h.
pub fn parse_go_duration(s: &str) -> Option<Duration> {
    let s = s.strip_prefix('+').unwrap_or(s);
    if s == "0" {
        return Some(Duration::ZERO);
    }
    if s.is_empty() || s.starts_with('-') {
        return None;
    }
    let mut total = 0f64;
    let mut rest = s;
    while !rest.is_empty() {
        let n = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
        if n == 0 {
            return None;
        }
        let num: f64 = rest[..n].parse().ok()?;
        rest = &rest[n..];
        let u = rest.find(|c: char| c.is_ascii_digit() || c == '.').unwrap_or(rest.len());
        let mult = match &rest[..u] {
            "ns" => 1e-9,
            "us" | "µs" | "μs" => 1e-6,
            "ms" => 1e-3,
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            _ => return None,
        };
        rest = &rest[u..];
        total += num * mult;
    }
    Some(Duration::from_secs_f64(total))
}


use crate::agent::AgentInner;
use crate::time::{clock, GoTime};
use crate::{Entry, EntryKind, Hub, State};
use serde_json::{Map, Value};
use std::sync::Arc;

impl Hub {
    /// Go `watchIdle`: checks the dispatcher every IDLE_COMPACT_TICK, forever.
    pub fn watch_idle(self: &Arc<Self>) {
        let h = Arc::downgrade(self);
        std::thread::spawn(move || loop {
            std::thread::sleep(IDLE_COMPACT_TICK);
            match h.upgrade() {
                Some(h) => h.compact_idle_dispatcher(),
                None => return,
            }
        });
    }

    /// Whether a session the dispatcher started is working or has background work.
    pub fn workers_busy(&self) -> bool {
        self.agents().iter().any(|a| {
            let i = a.mu.lock();
            i.meta.parent == "dispatcher" && (i.busy() || i.state == State::Background)
        })
    }

    /// Sends /compact to an idle claude dispatcher whose prompt cache is about to expire.
    pub fn compact_idle_dispatcher(&self) {
        let busy = self.workers_busy();
        let d = &self.dispatcher;
        {
            let mut i = d.mu.lock();
            let provider = if i.meta.provider.is_empty() { "claude" } else { i.meta.provider.as_str() };
            let idle = clock::now().sub(&i.idle_from).to_std().unwrap_or_default();
            let ok = provider == "claude"
                && i.state == State::Done
                && i.p.is_some()
                && !i.idle_from.is_zero()
                && i.editing == 0
                && i.queue.is_empty()
                && idle_compact_due(idle, i.ctx_used, busy, i.idle_compacted);
            if !ok {
                return;
            }
            i.compacting = true;
            i.idle_compacted = true;
            i.state = State::Working;
            i.activity = "Compacting".into();
            i.station = "Think".into();
            i.turn_from = GoTime::now();
        }
        d.changed();
        if let Err(e) = d.drv().send(d, "/compact", &[]) {
            d.fail(&e.to_string());
        }
    }
}

impl AgentInner {
    /// Go `claudeCompacted`: notes a compact_boundary (live `compact_metadata` or
    /// replayed `compactMetadata`) and takes the new context size.
    pub fn claude_compacted(&mut self, m: &Map<String, Value>) -> bool {
        let num = |meta: Option<&Map<String, Value>>, k: &str| meta.and_then(|x| x.get(k)).and_then(Value::as_f64).unwrap_or(0.0);
        let mut meta = m.get("compact_metadata").and_then(Value::as_object);
        let (mut pre, mut post) = (num(meta, "pre_tokens"), num(meta, "post_tokens"));
        if meta.is_none() {
            meta = m.get("compactMetadata").and_then(Value::as_object);
            pre = num(meta, "preTokens");
            post = num(meta, "postTokens");
        }
        let mut text = "Compacted the conversation".to_string();
        if pre > 0.0 && post > 0.0 {
            text = format!("{text} from {}k to {}k tokens", pre as i64 / 1000, post as i64 / 1000);
            self.ctx_used = post as i64;
        }
        self.add_entry(Entry { kind: EntryKind::Note, text, ..Default::default() });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::Agent;
    use crate::proc::Proc;
    use crate::traits::{AgentRef, Driver};
    use crate::types::{Image, Meta, Pending};
    use chrono::{TimeZone, Utc};
    use parking_lot::Mutex;
    use std::any::Any;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicI64, Ordering};

    static COMPACT_NOW_SECS: AtomicI64 = AtomicI64::new(0);
    fn pinned_clock() -> GoTime {
        GoTime::from_unix(COMPACT_NOW_SECS.load(Ordering::SeqCst), 0)
    }

    struct StubDriver {
        sent: Mutex<Vec<String>>,
        interrupts: std::sync::atomic::AtomicUsize,
        steers: bool,
    }
    impl StubDriver {
        fn new(steers: bool) -> Arc<Self> {
            Arc::new(StubDriver {
                sent: Mutex::new(Vec::new()),
                interrupts: std::sync::atomic::AtomicUsize::new(0),
                steers,
            })
        }
        fn delivered(&self) -> Vec<String> {
            self.sent.lock().clone()
        }
    }
    impl Driver for StubDriver {
        fn launch(&self, _a: &AgentRef) -> anyhow::Result<Arc<Proc>> {
            Ok(Arc::new(Proc::new("")))
        }
        fn send(&self, _a: &AgentRef, text: &str, _imgs: &[Image]) -> anyhow::Result<()> {
            self.sent.lock().push(text.to_string());
            Ok(())
        }
        fn interrupt(&self, _a: &AgentRef) {
            self.interrupts.fetch_add(1, Ordering::SeqCst);
        }
        fn answer(&self, _a: &AgentRef, _p: &Arc<Pending>, _al: bool, _alw: bool, _an: &BTreeMap<String, String>, _r: &str) {}
        fn set_mode(&self, _a: &AgentRef, _m: &str) {}
        fn set_effort(&self, _a: &AgentRef, _e: &str) {}
        fn history(&self, _a: &AgentRef) {}
        fn steers_mid_turn(&self) -> bool {
            self.steers
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    struct IdleFixture {
        _lock: parking_lot::MutexGuard<'static, ()>,
        hub: Arc<Hub>,
        drv: Arc<StubDriver>,
    }
    impl Drop for IdleFixture {
        fn drop(&mut self) {
            clock::set(None);
        }
    }

    fn idle_dispatcher(steers: bool) -> IdleFixture {
        let lock = crate::ui_data::CLOCK_TEST_LOCK.lock();
        let start = Utc.with_ymd_and_hms(2026, 11, 29, 12, 0, 0).unwrap();
        let later = start + chrono::Duration::from_std(IDLE_COMPACT_AFTER).unwrap();
        COMPACT_NOW_SECS.store(later.timestamp(), Ordering::SeqCst);
        clock::set(Some(pinned_clock));

        let hub = Hub::new(BTreeMap::new(), "");
        let drv = StubDriver::new(steers);
        hub.dispatcher.set_driver(drv.clone());
        drv.sent.lock().push("Plan the improbability drive".into());
        {
            let mut i = hub.dispatcher.mu.lock();
            i.state = State::Done;
            i.p = Some(Arc::new(Proc::new("")));
            i.idle_from = GoTime::from_utc(start);
            i.ctx_used = IDLE_COMPACT_MIN_CONTEXT + 1;
        }
        IdleFixture { _lock: lock, hub, drv }
    }

    #[test]
    fn idle_compact_due_cases() {
        let big = IDLE_COMPACT_MIN_CONTEXT + 1;
        let s = Duration::from_secs(1);
        let cases: &[(&str, Duration, i64, bool, bool, bool)] = &[
            ("idle past the threshold with a large context", IDLE_COMPACT_AFTER, big, false, false, true),
            ("not idle long enough", IDLE_COMPACT_AFTER - s, big, false, false, false),
            ("the cache may already have expired", COMPACT_DEADLINE, big, false, false, false),
            ("long after the cache expired", Duration::from_secs(3 * 3600), big, false, false, false),
            ("small context", IDLE_COMPACT_AFTER, IDLE_COMPACT_MIN_CONTEXT, false, false, false),
            ("a session it started is still running", IDLE_COMPACT_AFTER, big, true, false, false),
            ("already compacted this idle stretch", IDLE_COMPACT_AFTER, big, false, true, false),
        ];
        for &(name, idle, ctx, busy, compacted, want) in cases {
            assert_eq!(idle_compact_due(idle, ctx, busy, compacted), want, "{name}");
        }
    }

    #[test]
    fn idle_dispatcher_compacts_once_and_shows_a_note() {
        let f = idle_dispatcher(false);
        let d = &f.hub.dispatcher;

        f.hub.compact_idle_dispatcher();
        assert_eq!(f.drv.delivered(), vec!["Plan the improbability drive", "/compact"]);
        assert_eq!(d.snapshot().state, State::Working);
        assert!(d.snapshot().entries.iter().all(|e| e.text != "/compact"), "the transcript shows the raw /compact message");

        d.event(|i| {
            let m = serde_json::json!({
                "type": "system",
                "subtype": "compact_boundary",
                "compact_metadata": {"trigger": "manual", "pre_tokens": 182000.0, "post_tokens": 11000.0}
            });
            i.claude_compacted(m.as_object().unwrap())
        });
        {
            let mut i = d.mu.lock();
            i.state = State::Done;
            i.compacting = false;
        }
        let s = d.snapshot();
        let last = s.entries.last().unwrap();
        assert_eq!(last.kind, EntryKind::Note);
        assert_eq!(last.text, "Compacted the conversation from 182k to 11k tokens");
        assert_eq!(s.ctx_used, 11000);

        d.mu.lock().ctx_used = IDLE_COMPACT_MIN_CONTEXT + 1;
        f.hub.compact_idle_dispatcher();
        assert_eq!(f.drv.delivered().len(), 2, "compacted again in the same idle stretch");
    }

    #[test]
    fn idle_compact_waits_for_sessions_the_dispatcher_started() {
        let f = idle_dispatcher(false);
        let mine = Agent::new(Arc::downgrade(&f.hub), Meta { mode: "default".into(), parent: "dispatcher".into(), ..Default::default() });
        let users = Agent::new(Arc::downgrade(&f.hub), Meta { mode: "default".into(), ..Default::default() });
        users.mu.lock().state = State::Working;
        f.hub.mu.lock().agents = vec![mine.clone(), users];

        for st in [State::Working, State::Starting, State::Background] {
            mine.mu.lock().state = st;
            f.hub.compact_idle_dispatcher();
            assert_eq!(f.drv.delivered().len(), 1, "compacted while a session it started was {st}");
        }

        mine.mu.lock().state = State::Done;
        f.hub.compact_idle_dispatcher();
        assert_eq!(f.drv.delivered().len(), 2, "did not compact once its sessions were done");
    }

    #[test]
    fn compacting_disables_mid_turn_steering() {
        let f = idle_dispatcher(true);
        let d = &f.hub.dispatcher;
        f.hub.compact_idle_dispatcher();
        assert!(!d.mu.lock().steerable(d), "compacting dispatcher must not be steerable");
    }

    #[test]
    fn messages_during_idle_compaction_wait_for_it() {
        let f = idle_dispatcher(false);
        let d = f.hub.dispatcher.clone();
        f.hub.compact_idle_dispatcher();

        d.send("Are we there yet?");
        d.send_now("Now, please");
        f.hub.mu.lock().reports.push("Deep Thought finished its turn.".into());
        f.hub.flush_reports();
        assert_eq!(f.drv.delivered().len(), 2, "delivered during compaction: {:?}", f.drv.delivered());
        assert_eq!(f.drv.interrupts.load(Ordering::SeqCst), 0, "Send now interrupted the compaction");

        let want = "Are we there yet?\n\nNow, please\n\n[switchboard]\nDeep Thought finished its turn.";
        let after = || {
            let del = f.drv.delivered();
            if del.len() <= 2 { String::new() } else { del[2..].join("\n\n") }
        };
        for _ in 0..2 {
            if after() == want {
                break;
            }
            d.event(|i| {
                i.turn_end(&d, "");
                true
            });
            for _ in 0..400 {
                if d.snapshot().state == State::Working {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert_eq!(after(), want);
    }

    #[test]
    fn go_durations_parse() {
        assert_eq!(parse_go_duration("90s"), Some(Duration::from_secs(90)));
        assert_eq!(parse_go_duration("1h30m"), Some(Duration::from_secs(5400)));
        assert_eq!(parse_go_duration("1.5s"), Some(Duration::from_millis(1500)));
        assert_eq!(parse_go_duration("x"), None);
        assert_eq!(parse_go_duration("10"), None);
    }

    #[test]
    fn a_compact_boundary_becomes_a_note() {
        let mut i = AgentInner::default();
        let m = serde_json::json!({"type": "system", "subtype": "compact_boundary", "compact_metadata": {"trigger": "manual", "pre_tokens": 182000.0, "post_tokens": 11000.0}});
        i.claude_compacted(m.as_object().unwrap());
        assert_eq!(i.entries.last().unwrap().text, "Compacted the conversation from 182k to 11k tokens");
        assert_eq!(i.entries.last().unwrap().kind, EntryKind::Note);
        assert_eq!(i.ctx_used, 11000);
        let m = serde_json::json!({"compactMetadata": {"trigger": "manual", "preTokens": 27259, "postTokens": 10721}});
        i.claude_compacted(m.as_object().unwrap());
        assert_eq!(i.entries.last().unwrap().text, "Compacted the conversation from 27k to 10k tokens");
        i.claude_compacted(&Map::new());
        assert_eq!(i.entries.last().unwrap().text, "Compacted the conversation");
    }
}
