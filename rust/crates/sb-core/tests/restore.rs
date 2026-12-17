//! Port of restore_test.go.

use crossbeam_channel::{bounded, Receiver};
use parking_lot::Mutex;
use sb_core::agent::{Spend, Snapshot};
use sb_core::proc::Proc;
use sb_core::traits::{Driver, DriverFactory, HostProc};
use sb_hosts::{HostError, HostResult};
use sb_core::{Agent, EntryKind, Hub, Image, Meta, Pending, State};
use std::any::Any;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct FakeHostProc {
    done_tx: Mutex<Option<crossbeam_channel::Sender<()>>>,
    done_rx: Receiver<()>,
    closed: AtomicBool,
}

impl FakeHostProc {
    fn new() -> Arc<Self> {
        let (tx, rx) = bounded(1);
        Arc::new(Self {
            done_tx: Mutex::new(Some(tx)),
            done_rx: rx,
            closed: AtomicBool::new(false),
        })
    }

    fn finish(&self) {
        self.done_tx.lock().take();
    }
}

impl HostProc for FakeHostProc {
    fn write(&self, _line: &[u8]) -> HostResult<()> {
        Ok(())
    }
    fn close_input(&self) -> HostResult<()> {
        self.closed.store(true, Ordering::SeqCst);
        self.finish();
        Ok(())
    }
    fn done(&self) -> Receiver<()> {
        self.done_rx.clone()
    }
    fn err(&self) -> Option<HostError> {
        None
    }
    fn stderr(&self) -> String {
        String::new()
    }
    fn kill(&self) {
        self.finish();
    }
    fn pid(&self) -> i32 {
        0
    }
    fn lost(&self) -> bool {
        false
    }
}

/// Fake Claude-like driver: every turn asks permission (NeedsYou), and when
/// answered adds 0.25 to proc_cost and ends the turn (Done).
struct FakeClaudeDriver;

impl Driver for FakeClaudeDriver {
    fn launch(&self, a: &Arc<Agent>) -> anyhow::Result<Arc<Proc>> {
        let hp = FakeHostProc::new();
        let p = Arc::new(Proc::with_host("", hp.clone()));
        let (p2, a2) = (p.clone(), a.clone());
        std::thread::spawn(move || {
            let _ = hp.done().recv();
            p2.done.close();
            a2.exited(&p2, None);
        });
        Ok(p)
    }

    fn send(&self, a: &Arc<Agent>, _text: &str, _imgs: &[Image]) -> anyhow::Result<()> {
        let a2 = a.clone();
        std::thread::spawn(move || {
            let p = Arc::new(Pending {
                req_id: "req-1".into(),
                tool: "Bash".into(),
                summary: "make tea".into(),
                ..Default::default()
            });
            a2.event(|i| {
                i.ask(&a2, p);
                true
            });
        });
        Ok(())
    }

    fn interrupt(&self, _a: &Arc<Agent>) {}

    fn answer(
        &self,
        a: &Arc<Agent>,
        _p: &Arc<Pending>,
        _allow: bool,
        _always: bool,
        _answers: &BTreeMap<String, String>,
        _reason: &str,
    ) {
        let a2 = a.clone();
        std::thread::spawn(move || {
            a2.event(|i| {
                i.proc_cost += 0.25;
                i.cost = i.cost_base + i.proc_cost;
                i.cost_unknown = false;
                i.say("Here is your tea.");
                i.turn_end(&a2, "");
                true
            });
        });
    }

    fn set_mode(&self, _a: &Arc<Agent>, _mode: &str) {}
    fn set_effort(&self, _a: &Arc<Agent>, _effort: &str) {}
    fn history(&self, _a: &Arc<Agent>) {}
    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct FakeFactory;
impl DriverFactory for FakeFactory {
    fn driver_for(&self, _provider: &str, _cloud: bool, _demo: bool) -> Arc<dyn Driver> {
        Arc::new(FakeClaudeDriver)
    }
}

fn set_state(a: &Arc<Agent>, st: State) {
    a.mu.lock().state = st;
    a.changed();
}

fn by_title(h: &Arc<Hub>, title: &str) -> Arc<Agent> {
    h.agents()
        .into_iter()
        .find(|a| a.snapshot().meta.title == title)
        .unwrap_or_else(|| panic!("no session {title:?} after restart"))
}

fn wait_for(a: &Arc<Agent>, what: &str, pred: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let s = a.snapshot();
        if pred(&s) {
            return s;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what} (state={:?})", s.state);
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn tea(a: &Arc<Agent>) -> Snapshot {
    let a2 = a.clone();
    std::thread::spawn(move || a2.send("make a cup of tea"));
    let p = wait_for(a, "waiting on the user", |s| s.state == State::NeedsYou && !s.pending.is_empty())
        .pending[0]
        .clone();
    a.answer(&p.req_id, true, false, &BTreeMap::new());
    wait_for(a, "turn end", |s| s.state == State::Done)
}

#[test]
fn a_restart_shows_each_sessions_last_state_and_only_an_explicit_stop_as_stopped() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("state.json").to_string_lossy().to_string();
    let h = Hub::new(BTreeMap::new(), &path);
    h.install_drivers(Arc::new(FakeFactory));

    let arthur = h
        .new_session(Meta { title: "Arthur Dent".into(), cwd: tmp.path().to_string_lossy().into(), mode: "default".into(), ..Default::default() }, false)
        .unwrap();
    tea(&arthur);

    let trillian = h
        .new_session(Meta { title: "Trillian".into(), cwd: tmp.path().to_string_lossy().into(), mode: "default".into(), ..Default::default() }, false)
        .unwrap();
    {
        let t2 = trillian.clone();
        std::thread::spawn(move || t2.send("work out the improbability"));
    }
    wait_for(&trillian, "waiting on the user", |s| s.state == State::NeedsYou);

    let ford = h
        .new_session(Meta { title: "Ford Prefect".into(), cwd: tmp.path().to_string_lossy().into(), mode: "default".into(), ..Default::default() }, false)
        .unwrap();
    set_state(&ford, State::Working);

    let marvin = h
        .new_session(Meta { title: "Marvin".into(), cwd: tmp.path().to_string_lossy().into(), mode: "default".into(), ..Default::default() }, false)
        .unwrap();
    set_state(&marvin, State::Failed);

    let zaphod = h
        .new_session(Meta { title: "Zaphod Beeblebrox".into(), cwd: tmp.path().to_string_lossy().into(), mode: "default".into(), ..Default::default() }, false)
        .unwrap();
    set_state(&zaphod, State::Done);
    zaphod.stop();
    assert_eq!(zaphod.snapshot().state, State::Ended);

    h.stop_all();
    wait_for(&arthur, "process gone", |_| !arthur.running());
    wait_for(&trillian, "process gone", |_| !trillian.running());
    h.save();

    let h2 = Hub::new(BTreeMap::new(), &path);
    for (title, want) in [
        ("Arthur Dent", State::Done),
        ("Trillian", State::Done),
        ("Ford Prefect", State::Interrupted),
        ("Marvin", State::Failed),
        ("Zaphod Beeblebrox", State::Ended),
    ] {
        let got = by_title(&h2, title).snapshot().state;
        assert_eq!(got, want, "{title} after restart shows {got}, want {want}");
    }
    assert_eq!(by_title(&h2, "Ford Prefect").snapshot().state.to_string(), "Interrupted");
}

#[test]
fn a_session_saved_by_an_older_build_comes_back_ready() {
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().to_string_lossy().to_string();
    let path = tmp.path().join("state.json");
    let old = format!(
        r#"{{"settings": {{"theme": "Gruvbox"}}, "sessions": [{{"id": "42424242-0000-4000-8000-000000000042", "title": "Slartibartfast", "cwd": {cwd:?}, "mode": "default", "launched": false}}]}}"#
    );
    std::fs::write(&path, old).unwrap();
    let h = Hub::new(BTreeMap::new(), path.to_str().unwrap());
    assert_eq!(by_title(&h, "Slartibartfast").snapshot().state, State::Done);
    assert!(h.take_interrupted().is_empty(), "an older build's session counted as interrupted");
}

#[test]
fn resuming_after_a_restart_continues_each_interrupted_session_and_asks_once() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("state.json").to_string_lossy().to_string();
    let h = Hub::new(BTreeMap::new(), &path);
    h.install_drivers(Arc::new(FakeFactory));

    for title in ["Ford Prefect", "Deep Thought"] {
        let a = h
            .new_session(Meta { title: title.into(), cwd: tmp.path().to_string_lossy().into(), mode: "default".into(), ..Default::default() }, false)
            .unwrap();
        set_state(&a, State::Working);
    }
    let calm = h
        .new_session(Meta { title: "Arthur Dent".into(), cwd: tmp.path().to_string_lossy().into(), mode: "default".into(), ..Default::default() }, false)
        .unwrap();
    set_state(&calm, State::Done);
    h.stop_all();
    h.save();

    let h2 = Hub::new(BTreeMap::new(), &path);
    h2.install_drivers(Arc::new(FakeFactory));
    let list = h2.take_interrupted();
    let names: Vec<String> = list.iter().map(|a| a.snapshot().meta.title).collect();
    assert_eq!(names, vec!["Ford Prefect", "Deep Thought"]);
    assert!(h2.take_interrupted().is_empty(), "asked a second time about interrupted sessions");

    h2.resume(&list);
    for a in &list {
        let s = wait_for(a, "resumed", |s| s.state == State::NeedsYou);
        let sent = s
            .entries
            .iter()
            .rev()
            .find(|e| e.kind == EntryKind::User)
            .map(|e| e.text.as_str())
            .unwrap_or("");
        assert!(
            sent.contains("Switchboard restarted") && sent.contains("carry on where you left off"),
            "{} was sent {sent:?}",
            s.meta.title
        );
    }
    let calm2 = by_title(&h2, "Arthur Dent").snapshot();
    assert!(calm2.state == State::Done && calm2.entries.is_empty(), "non-interrupted session was resumed");
    h2.stop_all();
}

#[test]
fn the_dispatcher_can_message_an_interrupted_session() {
    let tmp = tempfile::tempdir().unwrap();
    let h = Hub::new(BTreeMap::new(), "");
    h.install_drivers(Arc::new(FakeFactory));
    let a = h
        .new_session(Meta { title: "Eddie".into(), cwd: tmp.path().to_string_lossy().into(), mode: "default".into(), ..Default::default() }, false)
        .unwrap();
    a.mu.lock().state = State::Interrupted;
    {
        let a2 = a.clone();
        std::thread::spawn(move || a2.send_from("carry on, shipboard computer", "dispatcher"));
    }
    wait_for(&a, "resumed", |s| s.state == State::NeedsYou);
    h.stop_all();
}

#[test]
fn a_sessions_cost_survives_a_restart_and_a_resumed_process_adds_on_top() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("state.json").to_string_lossy().to_string();
    let h = Hub::new(BTreeMap::new(), &path);
    h.install_drivers(Arc::new(FakeFactory));

    let zaphod = h
        .new_session(Meta { title: "Zaphod Beeblebrox".into(), cwd: tmp.path().to_string_lossy().into(), mode: "default".into(), ..Default::default() }, false)
        .unwrap();
    assert_eq!(tea(&zaphod).cost, 0.25);

    h.dispatcher.event(|i| {
        i.proc_cost = 0.42;
        i.cost = i.cost_base + i.proc_cost;
        i.cost_unknown = false;
        true
    });
    h.stop_all();
    wait_for(&zaphod, "process gone", |_| !zaphod.running());
    h.save();

    let h2 = Hub::new(BTreeMap::new(), &path);
    h2.install_drivers(Arc::new(FakeFactory));
    let ds = h2.dispatcher.snapshot();
    assert!(ds.cost == 0.42 && !ds.cost_unknown, "dispatcher cost after restart: {} (unknown {})", ds.cost, ds.cost_unknown);

    let again = by_title(&h2, "Zaphod Beeblebrox");
    let s = again.snapshot();
    assert!(s.cost == 0.25 && !s.cost_unknown, "cost after restart: {} (unknown {})", s.cost, s.cost_unknown);
    assert_eq!(tea(&again).cost, 0.50);
    h2.stop_all();
}

#[test]
fn a_session_saved_without_a_cost_shows_no_amount_rather_than_zero() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("state.json");
    let cwd = tmp.path().to_string_lossy().to_string();
    let session = |id: &str, title: &str, provider: &str, launched: bool| {
        format!(
            r#"{{"id": {id:?}, "title": {title:?}, "provider": {provider:?}, "cwd": {cwd:?}, "mode": "default", "goal": "Find the Question", "launched": {launched}}}"#
        )
    };
    let old = format!(
        r#"{{"settings": {{"theme": "Gruvbox"}}, "doneGoals": ["Find the Question"], "dispatcher": {}, "sessions": [{}, {}, {}]}}"#,
        session("42424242-0000-4000-8000-000000000001", "Dispatcher", "", true),
        session("42424242-0000-4000-8000-000000000002", "Deep Thought", "", true),
        session("42424242-0000-4000-8000-000000000003", "Eddie", "", false),
        session("42424242-0000-4000-8000-000000000004", "Hactar", "codex", false),
    );
    std::fs::write(&path, old).unwrap();
    let h = Hub::new(BTreeMap::new(), path.to_str().unwrap());
    for (title, unknown) in [("Deep Thought", true), ("Eddie", false), ("Hactar", true)] {
        assert_eq!(by_title(&h, title).snapshot().cost_unknown, unknown, "{title}");
    }
    assert!(h.dispatcher.snapshot().cost_unknown, "launched dispatcher without cost must be unknown");

    let mut all = Spend::default();
    let mut none = Spend::default();
    for a in h.agents() {
        all.add(&a.snapshot());
    }
    none.add(&by_title(&h, "Deep Thought").snapshot());
    assert_eq!(all.to_string(), "$0.00+");
    assert_eq!(none.to_string(), "");
    assert_eq!(Spend::default().to_string(), "$0.00");
}

#[test]
#[ignore = "claudeDriver.history lives in sb-drivers"]
fn claude_history_comes_back_when_the_folder_is_a_symlink() {}
