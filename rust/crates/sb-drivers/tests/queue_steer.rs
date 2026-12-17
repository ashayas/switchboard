//! Ports of `queue_test.go` (13 tests) and `steer_test.go` (2 test groups / 10 cases).

use parking_lot::Mutex;
use sb_core::agent::{Agent, Snapshot};
use sb_core::hub::Hub;
use sb_core::proc::Proc;
use sb_core::traits::{AgentRef, Driver};
use sb_core::types::{EntryKind, Image, Meta, Pending, Question, State};
use sb_drivers::claude;
use sb_drivers::driver::{apply_agent_event, DriverHooks};
use sb_drivers::lifecycle;
use sb_drivers::local_host::LocalHosts;
use sb_drivers::session::Session;
use serde_json::json;
use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Default)]
struct StubDriver {
    steers: bool,
    mu: Mutex<StubInner>,
}

#[derive(Default)]
struct StubInner {
    sent: Vec<String>,
    interrupts: usize,
    answers: Vec<String>,
}

impl StubDriver {
    fn new(steers: bool) -> Arc<Self> {
        Arc::new(Self { steers, mu: Mutex::new(StubInner::default()) })
    }

    fn delivered(&self) -> Vec<String> {
        self.mu.lock().sent.clone()
    }

    fn interrupts(&self) -> usize {
        self.mu.lock().interrupts
    }
}

impl Driver for StubDriver {
    fn launch(&self, _a: &AgentRef) -> anyhow::Result<Arc<Proc>> {
        Ok(Arc::new(Proc::new("")))
    }

    fn send(&self, _a: &AgentRef, text: &str, _imgs: &[Image]) -> anyhow::Result<()> {
        self.mu.lock().sent.push(text.to_string());
        Ok(())
    }

    fn interrupt(&self, a: &AgentRef) {
        self.mu.lock().interrupts += 1;
        let a2 = a.clone();
        std::thread::spawn(move || end_turn(&a2));
    }

    fn answer(
        &self,
        _a: &AgentRef,
        _p: &Arc<Pending>,
        allow: bool,
        _always: bool,
        _answers: &BTreeMap<String, String>,
        reason: &str,
    ) {
        let mut g = self.mu.lock();
        if allow {
            g.answers.push("allow".into());
        } else {
            g.answers.push(format!("deny:{reason}"));
        }
    }

    fn set_mode(&self, _a: &AgentRef, _mode: &str) {}
    fn set_effort(&self, _a: &AgentRef, _effort: &str) {}
    fn history(&self, _a: &AgentRef) {}

    fn steers_mid_turn(&self) -> bool {
        self.steers
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn end_turn(a: &Arc<Agent>) {
    apply_agent_event(a, None, &DriverHooks::default(), |s| {
        s.turn_end("");
        true
    });
}

fn echo(a: &Arc<Agent>) {
    let p = a.proc();
    apply_agent_event(a, p.as_ref(), &DriverHooks::default(), |s| {
        claude::apply(
            s,
            p.is_some(),
            &json!({"type": "user", "isReplay": true, "message": {"role": "user", "content": "x"}}),
        )
    });
}

fn tmp_dir(tag: &str) -> String {
    let d = std::env::temp_dir().join(format!("sb-q-{tag}-{}-{}", std::process::id(), sb_drivers::util::new_id()));
    std::fs::create_dir_all(&d).unwrap();
    d.to_string_lossy().into_owned()
}

fn stub_agent(tag: &str, steers: bool) -> (Arc<Hub>, Arc<Agent>, Arc<StubDriver>) {
    let h = Hub::new(BTreeMap::new(), "");
    h.install_hosts(LocalHosts::new(&h));
    let a = lifecycle::new_agent(&h, Meta { cwd: tmp_dir(tag), mode: "default".into(), ..Default::default() });
    let d = StubDriver::new(steers);
    a.set_driver(d.clone());
    (h, a, d)
}

fn busy_agent(tag: &str) -> (Arc<Hub>, Arc<Agent>, Arc<StubDriver>) {
    let (h, a, d) = stub_agent(tag, false);
    lifecycle::send(&a, "Find the Ultimate Question");
    assert_eq!(a.snapshot().state, State::Working, "after the first message the state should be Working");
    (h, a, d)
}

fn queued_texts(s: &Snapshot) -> Vec<String> {
    s.queued.iter().map(|q| q.text.clone()).collect()
}

fn user_texts(s: &Snapshot) -> Vec<String> {
    s.entries.iter().filter(|e| e.kind == EntryKind::User).map(|e| e.text.clone()).collect()
}

fn want_delivered(d: &StubDriver, want: &[&str]) {
    let want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let got = d.delivered();
        if got == want {
            return;
        }
        assert!(Instant::now() < deadline, "delivered {got:?}, want {want:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for(a: &Arc<Agent>, what: &str, pred: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let s = a.snapshot();
        if pred(&s) {
            return s;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}; state={:?}", s.state);
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ---------------------------------------------------------------------------
// queue_test.go ports

#[test]
fn messages_sent_mid_turn_wait_as_pending_and_reach_the_agent_together_when_the_turn_ends() {
    let (_h, a, d) = busy_agent("midturn");
    lifecycle::send(&a, "Bring a towel");
    lifecycle::send(&a, "Mind the Vogons");

    let s = a.snapshot();
    assert_eq!(queued_texts(&s), vec!["Bring a towel", "Mind the Vogons"]);
    assert_eq!(user_texts(&s), vec!["Find the Ultimate Question"]);
    want_delivered(&d, &["Find the Ultimate Question"]);

    end_turn(&a);
    want_delivered(&d, &["Find the Ultimate Question", "Bring a towel\n\nMind the Vogons"]);
    let s = wait_for(&a, "pending cleared", |s| s.queued.is_empty() && s.state == State::Working);
    assert_eq!(user_texts(&s), vec!["Find the Ultimate Question", "Bring a towel", "Mind the Vogons"]);
}

#[test]
fn a_cleared_pending_message_is_never_delivered() {
    let (_h, a, d) = busy_agent("cleared");
    lifecycle::send(&a, "Bring a towel");
    lifecycle::send(&a, "Mind the Vogons");
    let first_id = a.snapshot().queued[0].id;
    lifecycle::clear_queued(&a, first_id);

    assert_eq!(queued_texts(&a.snapshot()), vec!["Mind the Vogons"]);
    end_turn(&a);
    want_delivered(&d, &["Find the Ultimate Question", "Mind the Vogons"]);
}

#[test]
fn an_edited_pending_message_is_delivered_with_its_new_text_and_holds_delivery_while_open() {
    let (_h, a, d) = busy_agent("edited");
    lifecycle::send(&a, "Bring a towel");
    let id = a.snapshot().queued[0].id;
    assert_eq!(lifecycle::begin_edit(&a, id).as_deref(), Some("Bring a towel"));
    end_turn(&a);
    wait_for(&a, "turn end", |s| s.state == State::Done);
    assert_eq!(d.delivered().len(), 1, "delivered while a pending message was being edited");

    lifecycle::end_edit(&a, id, "Bring two towels", true);
    want_delivered(&d, &["Find the Ultimate Question", "Bring two towels"]);
}

#[test]
fn a_cancelled_edit_delivers_the_original_text() {
    let (_h, a, d) = busy_agent("cancelled");
    lifecycle::send(&a, "Bring a towel");
    let id = a.snapshot().queued[0].id;
    lifecycle::begin_edit(&a, id);
    end_turn(&a);
    lifecycle::end_edit(&a, id, "", false);
    want_delivered(&d, &["Find the Ultimate Question", "Bring a towel"]);
}

#[test]
fn saving_an_empty_edit_clears_the_pending_message() {
    let (_h, a, d) = busy_agent("emptyedit");
    lifecycle::send(&a, "Bring a towel");
    let id = a.snapshot().queued[0].id;
    lifecycle::begin_edit(&a, id);
    lifecycle::end_edit(&a, id, "  ", true);
    assert!(a.snapshot().queued.is_empty());
    end_turn(&a);
    wait_for(&a, "turn end", |s| s.state == State::Done);
    assert_eq!(d.delivered().len(), 1);
}

#[test]
fn send_now_interrupts_the_turn_and_delivers_every_pending_message_in_order() {
    let (_h, a, d) = busy_agent("sendnow");
    lifecycle::send(&a, "Bring a towel");
    lifecycle::send_now(&a, "Stop, the Vogons are here");

    want_delivered(&d, &["Find the Ultimate Question", "Bring a towel\n\nStop, the Vogons are here"]);
    assert_eq!(d.interrupts(), 1);
}

#[test]
fn a_plain_interrupt_delivers_pending_messages() {
    let (_h, a, d) = busy_agent("plainint");
    lifecycle::send(&a, "Bring a towel");
    lifecycle::interrupt(&a);
    want_delivered(&d, &["Find the Ultimate Question", "Bring a towel"]);
}

#[test]
fn pending_messages_survive_a_failure_and_go_with_the_next_message() {
    let (_h, a, d) = busy_agent("failure");
    lifecycle::send(&a, "Bring a towel");
    let p = a.proc().unwrap();
    lifecycle::exited(&a, &p, Some("Marvin unplugged it".into()));

    let s = a.snapshot();
    assert_eq!(s.state, State::Failed);
    assert_eq!(queued_texts(&s), vec!["Bring a towel"]);
    lifecycle::send(&a, "Try again");
    want_delivered(&d, &["Find the Ultimate Question", "Bring a towel\n\nTry again"]);
}

#[test]
fn send_now_on_a_stopped_session_starts_it_with_the_pending_messages() {
    let (_h, a, d) = busy_agent("stoppedsendnow");
    lifecycle::send(&a, "Bring a towel");
    let p = a.proc().unwrap();
    lifecycle::exited(&a, &p, None);
    lifecycle::send_now(&a, "");
    want_delivered(&d, &["Find the Ultimate Question", "Bring a towel"]);
}

#[test]
fn a_dispatcher_message_to_a_busy_session_is_queued_and_marked() {
    let (_h, a, d) = busy_agent("dispmsg");
    let (held, _) = lifecycle::queue(&a, "Report to Zaphod", "dispatcher", false);
    assert!(held, "dispatcher message to busy session should be queued");
    let s = a.snapshot();
    assert_eq!(s.queued.len(), 1);
    assert_eq!(s.queued[0].text, "Report to Zaphod");
    assert_eq!(s.queued[0].from, "dispatcher");
    end_turn(&a);
    want_delivered(&d, &["Find the Ultimate Question", "Report to Zaphod"]);
}

#[test]
fn a_message_after_a_stop_waits_for_the_stopped_agent_to_exit() {
    let (_h, a, d) = stub_agent("afterstop", false);
    let old = Arc::new(Proc::new(""));
    {
        let mut i = a.mu.lock();
        i.p = Some(old.clone());
        i.state = State::Done;
    }
    lifecycle::stop(&a);
    lifecycle::send(&a, "one more thing");
    assert_eq!(d.delivered().len(), 0, "the message went to the agent that is stopping");
    assert_eq!(a.snapshot().queued.len(), 1);
    old.done.close();
    lifecycle::exited(&a, &old, None);
    wait_for(&a, "the message to start a new turn", |_| {
        d.delivered().len() == 1 && a.proc().is_some_and(|p| !Arc::ptr_eq(&p, &old))
    });
}

#[test]
fn a_stop_does_not_send_what_was_queued_before_it() {
    let (_h, a, d) = stub_agent("beforestop", false);
    let old = Arc::new(Proc::new(""));
    {
        let mut i = a.mu.lock();
        i.p = Some(old.clone());
        i.state = State::Working;
    }
    lifecycle::send(&a, "and then the towel");
    lifecycle::stop(&a);
    old.done.close();
    lifecycle::exited(&a, &old, None);
    std::thread::sleep(Duration::from_millis(150));
    let s = a.snapshot();
    assert_eq!(d.delivered().len(), 0);
    assert_eq!(s.state, State::Ended);
    assert!(a.proc().is_none());
}

#[test]
fn moving_an_edit_to_another_pending_message_keeps_delivery_held() {
    let (_h, a, d) = busy_agent("switchedit");
    lifecycle::send(&a, "Bring a towel");
    lifecycle::send(&a, "Mind the Vogons");
    let q = a.snapshot().queued;
    lifecycle::begin_edit(&a, q[0].id);
    end_turn(&a);
    wait_for(&a, "turn end", |s| s.state == State::Done);
    assert_eq!(lifecycle::switch_edit(&a, q[0].id, q[1].id).as_deref(), Some("Mind the Vogons"));
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(d.delivered().len(), 1, "delivered while moving the edit");
    lifecycle::end_edit(&a, q[1].id, "", false);
    want_delivered(&d, &["Find the Ultimate Question", "Bring a towel\n\nMind the Vogons"]);
}

// ---------------------------------------------------------------------------
// steer_test.go ports

fn steer_agent(tag: &str, steers: bool) -> (Arc<Hub>, Arc<Agent>, Arc<StubDriver>) {
    let (h, a, d) = stub_agent(tag, steers);
    lifecycle::send_from(&a, "Find the Ultimate Question", "dispatcher");
    assert_eq!(a.snapshot().state, State::Working);
    (h, a, d)
}

#[test]
fn mid_turn_message_routing() {
    type Setup = Box<dyn Fn(&Arc<Agent>)>;
    let cases: Vec<(&str, bool, &str, Option<Setup>, bool)> = vec![
        ("claude working", true, "", None, false),
        ("codex or gemini working", false, "", None, true),
        (
            "claude permission prompt",
            true,
            "dispatcher",
            Some(Box::new(|a| {
                let mut i = a.mu.lock();
                i.pending = vec![Arc::new(Pending { req_id: "r1".into(), tool: "Bash".into(), ..Default::default() })];
                i.state = State::NeedsYou;
            })),
            true,
        ),
        (
            "claude question",
            true,
            "dispatcher",
            Some(Box::new(|a| {
                let mut i = a.mu.lock();
                i.pending = vec![Arc::new(Pending { req_id: "r1".into(), questions: vec![Question::default()], ..Default::default() })];
                i.state = State::NeedsYou;
            })),
            true,
        ),
        (
            "claude stopping",
            true,
            "",
            Some(Box::new(|a| {
                a.mu.lock().stop_asked = true;
            })),
            true,
        ),
        (
            "claude compacting",
            true,
            "",
            Some(Box::new(|a| {
                a.mu.lock().compacting = true;
            })),
            true,
        ),
        (
            "claude host away",
            true,
            "",
            Some(Box::new(|a| {
                a.mu.lock().meta.host = "nowhere".into();
            })),
            true,
        ),
        (
            "claude message being edited",
            true,
            "",
            Some(Box::new(|a| {
                let mut i = a.mu.lock();
                i.enqueue("Draft", "");
                i.editing = i.queue_id;
            })),
            true,
        ),
    ];

    for (name, steers, from, setup, want_queued) in cases {
        let (_h, a, _d) = steer_agent("steer", steers);
        if let Some(f) = setup {
            f(&a);
        }
        if from != "dispatcher" {
            lifecycle::send_from(&a, "Bring a towel", from);
        } else {
            let (held, _) = lifecycle::queue(&a, "Bring a towel", from, false);
            if !held {
                lifecycle::send_from(&a, "Bring a towel", from);
            }
        }
        let s = a.snapshot();
        let queued = queued_texts(&s).iter().any(|t| t == "Bring a towel");
        assert_eq!(queued, want_queued, "{name}: queued={queued}, want {want_queued}, queue={:?}, state={:?}", queued_texts(&s), s.state);
        if !want_queued {
            assert_eq!(user_texts(&s), vec!["Find the Ultimate Question", "Bring a towel"], "{name}: transcript");
            assert_eq!(s.state, State::Working, "{name}: state after steering");
        }
    }
}

#[test]
fn mid_turn_message_routing_turn_tracking() {
    // Subcase 1: absorbed into the running turn
    {
        let (_h, a, _d) = steer_agent("track1", true);
        echo(&a);
        lifecycle::send(&a, "Bring a towel");
        echo(&a);
        assert_eq!(a.snapshot().meta.turn_by, "user and dispatcher");
        end_turn(&a);
        assert_eq!(a.snapshot().state, State::Done);
    }
    // Subcase 2: read after the turn ends starts the next turn
    {
        let (_h, a, _d) = steer_agent("track2", true);
        echo(&a);
        lifecycle::send(&a, "Bring a towel");
        end_turn(&a);
        let s = a.snapshot();
        assert_eq!(s.state, State::Working);
        assert_eq!(s.meta.turn_by, "user");
        echo(&a);
        end_turn(&a);
        let s = a.snapshot();
        assert_eq!(s.state, State::Done);
        assert!(s.queued.is_empty());
    }
}
