//! Port of dispatch_tools_test.go (all 15 tests).

mod common;

use common::{
    add_bg_sub, args, ask_bash, ask_towel, commit_all, end_turn, git, named_stub, rpc,
    settled_dir, test_repo, wait_for, wall_session, want_delivered, StubDriver,
};
use sb_core::agent::Agent;
use sb_core::hub::Hub;
use sb_core::time::GoTime;
use sb_core::types::{Meta, State};
use sb_mcp::hub::{answer_agent, create_session, deliver_message, HubMcp};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

fn queued_texts(s: &sb_core::agent::Snapshot) -> Vec<String> {
    s.queued.iter().map(|q| q.text.clone()).collect()
}

#[test]
fn test_send_message_queues_behind_a_question_to_the_user_instead_of_denying_it() {
    let (_td, h, a, d) = named_stub("Arthur Dent");
    deliver_message(&h, &a, "Pack for the trip", "");
    ask_towel(&a);
    let m = HubMcp::for_hub(&h);

    for call_args in [
        json!({"session": "Arthur Dent", "text": "Ford says hurry"}),
        json!({"session": "Arthur Dent", "text": "Vogons are coming", "deny_pending": true}),
    ] {
        let out = m.call("send_message", args(call_args)).unwrap();
        let want = "Queued: Arthur Dent is waiting on the user's answer to a question";
        assert!(out.starts_with(want), "send_message said {out:?}, want prefix {want:?}");
    }
    let s = a.snapshot();
    assert_eq!(s.pending.len(), 1);
    assert_eq!(s.state, State::NeedsYou);
    assert!(d.answered().is_empty(), "the question was answered for the user: {:?}", d.answered());
    assert_eq!(queued_texts(&s), vec!["Ford says hurry", "Vogons are coming"]);

    let picks = BTreeMap::from([("Which towel should Arthur pack?".into(), "Beach towel".into())]);
    answer_agent(&h, &a, "req_towel", true, false, &picks, "");
    end_turn(&h, &a);
    want_delivered(&a, &d, &["Pack for the trip", "Ford says hurry\n\nVogons are coming"]);
}

#[test]
fn test_send_message_queues_behind_a_permission_prompt_unless_told_to_deny_it() {
    let (_td, h, a, d) = named_stub("Marvin");
    deliver_message(&h, &a, "Clean the ship", "");
    ask_bash(&a, "req_rm", "rm -rf /tmp/vogon-poetry");
    let m = HubMcp::for_hub(&h);

    let out = m.call("send_message", args(json!({"session": "Marvin", "text": "Cheer up"}))).unwrap();
    assert!(out.starts_with("Queued: Marvin is waiting on the user") && out.contains("deny_pending"), "send_message said {out:?}");
    assert_eq!(a.snapshot().pending.len(), 1);
    assert!(d.answered().is_empty());

    let out = m.call("send_message", args(json!({"session": "Marvin", "text": "Leave the poetry", "deny_pending": true}))).unwrap();
    assert_eq!(out, "Sent.");
    wait_for(&a, "prompt denied", |s| s.pending.is_empty() && !d.answered().is_empty());
    let got = d.answered();
    assert!(got.len() == 1 && got[0].starts_with("deny:") && got[0].contains("Leave the poetry"), "answers {got:?}");
}

#[test]
fn test_read_session_shows_a_question_and_then_its_answer() {
    let (_td, h, a, _d) = named_stub("Trillian");
    deliver_message(&h, &a, "Pack for the trip", "");
    ask_towel(&a);
    let m = HubMcp::for_hub(&h);

    let out = m.call("read_session", args(json!({"session": "Trillian"}))).unwrap();
    for want in [
        "Which towel should Arthur pack?",
        "Towel",
        "Beach towel",
        "Big enough to lie on",
        "Bath towel",
        "multiSelect",
        "waiting on the user",
    ] {
        assert!(out.contains(want), "read_session is missing {want:?}:\n{out}");
    }

    let picks = BTreeMap::from([("Which towel should Arthur pack?".into(), "Beach towel".into())]);
    answer_agent(&h, &a, "req_towel", true, false, &picks, "");
    a.event(|i| {
        if let Some(e) = i.entries.iter_mut().find(|e| e.id == "toolu_towel") {
            e.detail = r#"User has answered your questions: "Which towel should Arthur pack?"="Beach towel". You can now continue with the user's answers in mind."#.into();
        }
        true
    });
    let out = m.call("read_session", args(json!({"session": "Trillian"}))).unwrap();
    assert!(
        out.contains(r#""Which towel should Arthur pack?"="Beach towel""#) && !out.contains("waiting on the user"),
        "read_session after the answer:\n{out}"
    );
}

#[test]
fn test_read_session_shows_what_a_permission_prompt_wants_to_run() {
    let (_td, h, a, _d) = named_stub("Zaphod Beeblebrox");
    deliver_message(&h, &a, "Steal the ship", "");
    ask_bash(&a, "req_go", "./infinite-improbability --engage");
    let m = HubMcp::for_hub(&h);

    let out = m.call("read_session", args(json!({"session": "Zaphod Beeblebrox"}))).unwrap();
    assert!(
        out.contains("waiting on the user to allow Bash: ./infinite-improbability --engage"),
        "read_session does not show the prompt:\n{out}"
    );
}

#[test]
fn test_turn_reports_say_who_sent_the_message_that_started_the_turn() {
    let (_td, h, a, _d) = named_stub("Ford Prefect");
    a.mu.lock().meta.parent = "dispatcher".into();
    let inbox = Arc::new(StubDriver::default());
    h.dispatcher.set_driver(inbox.clone());
    let m = HubMcp::for_hub(&h);

    m.call("send_message", args(json!({"session": "Ford Prefect", "text": "Hitch a ride"}))).unwrap();
    wait_for(&a, "turn started", |s| s.state == State::Working);
    end_turn(&h, &a);

    wait_for(&h.dispatcher, "report 1", |_| !inbox.delivered().is_empty());
    let r1 = inbox.delivered()[0].clone();
    assert!(r1.contains("Ford Prefect") && r1.contains("finished its turn after your message"), "report {r1:?}");
    let out = m.call("list_sessions", args(json!({}))).unwrap();
    assert!(out.contains(r#""from":"dispatcher""#), "list_sessions: {out}");

    deliver_message(&h, &a, "Find a towel", "");
    end_turn(&h, &a);
    wait_for(&h.dispatcher, "report 2", |_| inbox.delivered().len() >= 2);
    let r2 = inbox.delivered()[1].clone();
    assert!(r2.contains("finished its turn after a message from the user"), "report {r2:?}");
    let out = m.call("list_sessions", args(json!({}))).unwrap();
    assert!(out.contains(r#""from":"user""#), "list_sessions after user turn: {out}");
    let out = m.call("read_session", args(json!({"session": "Ford Prefect"}))).unwrap();
    assert!(out.contains("last turn from the user"), "read_session:\n{out}");
}

fn list_rows(m: &HubMcp, a: Value) -> Vec<String> {
    let out = m.call("list_sessions", args(a)).unwrap();
    let line = out.split('\n').next().unwrap_or("");
    let Ok(rows) = serde_json::from_str::<Vec<Value>>(line) else {
        return Vec::new();
    };
    let mut titles: Vec<String> = rows.iter().map(|r| r["title"].as_str().unwrap().to_string()).collect();
    titles.sort();
    titles
}

#[test]
fn test_list_sessions_hides_done_goals_and_filters() {
    let h = Hub::new(BTreeMap::new(), "");
    let m = HubMcp::for_hub(&h);
    let heart_td = settled_dir();
    let vogon_td = settled_dir();
    let heart = heart_td.path().to_string_lossy().to_string();
    let vogon = vogon_td.path().to_string_lossy().to_string();

    wall_session(&h, Meta { title: "Arthur Dent".into(), goal: "Find the Question".into(), cwd: heart.clone(), ..Default::default() });
    wall_session(&h, Meta { title: "Ford Prefect".into(), goal: "Find the Question".into(), cwd: vogon, ..Default::default() });
    let busy = wall_session(&h, Meta { title: "Trillian".into(), goal: "Fly the ship".into(), cwd: heart.clone(), ..Default::default() });
    busy.mu.lock().state = State::Working;
    wall_session(&h, Meta { title: "Deep Thought".into(), goal: "Compute the Answer".into(), cwd: heart.clone(), ..Default::default() });
    h.mu.lock().done_goals.insert("Compute the Answer".into(), GoTime::now());

    let cases: [(Value, Vec<&str>); 7] = [
        (json!({}), vec!["Arthur Dent", "Ford Prefect", "Trillian"]),
        (json!({"include_done": true}), vec!["Arthur Dent", "Deep Thought", "Ford Prefect", "Trillian"]),
        (json!({"goal": "Find the Question"}), vec!["Arthur Dent", "Ford Prefect"]),
        (json!({"goal": "Compute the Answer"}), vec![]),
        (json!({"goal": "Compute the Answer", "include_done": true}), vec!["Deep Thought"]),
        (json!({"state": "working"}), vec!["Trillian"]),
        (json!({"folder": heart}), vec!["Arthur Dent", "Trillian"]),
    ];
    for (filter, want) in cases {
        let got = list_rows(&m, filter.clone());
        let want: Vec<String> = want.into_iter().map(String::from).collect();
        assert_eq!(got, want, "list_sessions {filter}");
    }
    let out = m.call("list_sessions", args(json!({}))).unwrap();
    assert!(out.contains("1 session in done goals") && !out.contains("\n  "), "list_sessions:\n{out}");
}

fn session_changes(m: &HubMcp, r: &str) -> Value {
    let out = m.call("session_changes", args(json!({"session": r}))).unwrap();
    let w: Vec<Value> = serde_json::from_str(&out).unwrap();
    assert_eq!(w.len(), 1, "session_changes {out}");
    w.into_iter().next().unwrap()
}

fn session_writes(a: &Arc<Agent>, dir: &Path, files: &[(&str, &str)]) {
    let direct = sb_repo::Direct::default();
    let mut paths = Vec::new();
    for (name, body) in files {
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        paths.push(p.to_string_lossy().to_string());
    }
    let blobs = direct.hash_edits(&dir.to_string_lossy(), &paths);
    a.mu.lock().meta.touched.extend(blobs);
}

#[test]
fn test_session_changes_says_which_of_its_files_are_committed_on_a_shared_checkout() {
    let (_td, dir) = test_repo();
    let h = Hub::new(BTreeMap::new(), "");
    let a = create_session(&h, Meta { title: "Deep Thought".into(), cwd: dir.to_string_lossy().into(), mode: "default".into(), ..Default::default() }, false).unwrap();
    let direct = sb_repo::Direct::default();
    let id = a.meta().id;
    let cp = direct.checkpoint(&dir.to_string_lossy(), &sb_repo::checkpoint_ref(&id, 0)).unwrap();
    a.mu.lock().meta.checkpoints.push(cp);
    a.set_driver(Arc::new(StubDriver::default()));
    let m = HubMcp::for_hub(&h);

    deliver_message(&h, &a, "Write the Guide", "");
    session_writes(
        &a,
        &dir,
        &[
            ("guide.txt", "Mostly harmless"),
            ("towel.txt", "Bring a towel"),
            ("babel.txt", "Put the fish in your ear"),
        ],
    );
    std::fs::write(dir.join("magrathea/a.txt"), "Slartibartfast was here").unwrap();
    end_turn(&h, &a);

    commit_all(&dir, &["guide.txt"]);
    std::fs::write(dir.join("babel.txt"), "Fish removed by Zaphod").unwrap();

    let w = session_changes(&m, "Deep Thought");
    assert_eq!(
        w["files"],
        json!([
            {"path": "babel.txt", "status": "changed_since"},
            {"path": "guide.txt", "status": "committed"},
            {"path": "magrathea/a.txt", "status": "uncommitted"},
            {"path": "towel.txt", "status": "uncommitted"},
        ])
    );
    assert_eq!(w["merged"], false);

    std::fs::write(dir.join("guide.txt"), "Mostly harmless, revised by Ford").unwrap();
    commit_all(&dir, &["guide.txt", "towel.txt", "magrathea/a.txt"]);
    let w = session_changes(&m, "Deep Thought");
    assert_eq!(w["merged"], true, "only changed_since left: {w}");

    std::fs::write(dir.join("babel.txt"), "Put the fish in your ear").unwrap();
    commit_all(&dir, &["babel.txt"]);
    let w = session_changes(&m, "Deep Thought");
    assert_eq!(w["merged"], true, "every file committed: {w}");
}

#[test]
fn test_session_changes_in_a_worktree_waits_for_the_branch_to_merge() {
    let (_td, dir) = test_repo();
    let home = settled_dir();
    let direct = sb_repo::Direct::default();
    let added = direct.add_worktree(&dir.to_string_lossy(), &home.path().to_string_lossy(), "Trillian", "").unwrap();
    let h = Hub::new(BTreeMap::new(), "");
    let a = wall_session(
        &h,
        Meta {
            title: "Trillian".into(),
            cwd: added.path.clone(),
            repo: direct.root(&dir.to_string_lossy()),
            worktree: added.path.clone(),
            work_branch: added.branch.clone(),
            mode: "default".into(),
            ..Default::default()
        },
    );
    a.set_driver(Arc::new(StubDriver::default()));
    let m = HubMcp::for_hub(&h);

    deliver_message(&h, &a, "Plot a course", "");
    session_writes(&a, Path::new(&added.path), &[("course.txt", "Magrathea")]);
    end_turn(&h, &a);
    commit_all(Path::new(&added.path), &["course.txt"]);

    let w = session_changes(&m, "Trillian");
    assert_eq!(w["files"], json!([{"path": "course.txt", "status": "committed"}]));
    assert_eq!(w["merged"], false);
    assert!(w["worktree_left"].as_str().unwrap_or("").contains("not merged"), "before merge: {w}");

    git(
        &dir,
        &[("GIT_COMMITTER_NAME", "Arthur Dent"), ("GIT_COMMITTER_EMAIL", "arthur@example.example")],
        &["merge", "-q", "--ff-only", &added.branch],
    )
    .unwrap();
    let w = session_changes(&m, "Trillian");
    assert_eq!(w["merged"], true, "after merge: {w}");
}

#[test]
fn test_deny_pending_attributes_the_reason_to_the_dispatcher() {
    let (_td, h, a, d) = named_stub("Marvin");
    deliver_message(&h, &a, "Clean the ship", "");
    ask_bash(&a, "req_rm", "rm -rf /tmp/vogon-poetry");
    let m = HubMcp::for_hub(&h);

    m.call("send_message", args(json!({"session": "Marvin", "text": "Leave the poetry", "deny_pending": true}))).unwrap();
    wait_for(&a, "prompt denied", |s| s.pending.is_empty() && !d.answered().is_empty());
    let got = d.answered();
    assert!(
        got.len() == 1 && !got[0].contains("the user said") && got[0].contains("dispatcher said:\nLeave the poetry"),
        "answers {got:?}"
    );
}

#[test]
fn test_a_typed_message_denies_a_prompt_in_the_users_name() {
    let (_td, h, a, d) = named_stub("Marvin");
    deliver_message(&h, &a, "Clean the ship", "");
    ask_bash(&a, "req_rm", "rm -rf /tmp/vogon-poetry");
    deliver_message(&h, &a, "Not the poetry, Marvin", "");
    wait_for(&a, "prompt denied", |s| s.pending.is_empty() && !d.answered().is_empty());
    let got = d.answered();
    assert!(got.len() == 1 && got[0].contains("the user said:\nNot the poetry, Marvin"), "answers {got:?}");
}

#[test]
fn test_send_message_with_force_interrupts_the_turn_and_delivers_at_once() {
    let (_td, h, a, d) = named_stub("Zaphod Beeblebrox");
    deliver_message(&h, &a, "Steal the Heart of Gold", "");
    // Give the agent a dummy running proc handle so SendNow sees it as live, OR simulate queued message.
    // Wait: let's enqueue a second message while Working and set a fake Proc so `p.is_some()` is true!
    // Actually let's check: in Go stubDriver sets `a.p = &proc{}` on launch.
    // Let's enqueue directly like a second user Send while busy, and let's check SendNow behavior.
    a.mu.lock().enqueue("Bring the Pan Galactic Gargle Blaster", "");
    a.mu.lock().p = Some(Arc::new(sb_core::proc::Proc::new("")));

    let m = HubMcp::for_hub(&h);
    let out = m.call("send_message", args(json!({"session": "Zaphod Beeblebrox", "text": "Head for Magrathea instead", "force": true}))).unwrap();
    assert!(out.starts_with("Sent: interrupted Zaphod Beeblebrox's turn"), "send_message said {out:?}");
    want_delivered(&a, &d, &["Steal the Heart of Gold", "Bring the Pan Galactic Gargle Blaster\n\nHead for Magrathea instead"]);
    assert_eq!(d.interrupt_count(), 1);
}

#[test]
fn test_send_message_without_force_waits_for_the_turn_to_end() {
    let (_td, h, a, d) = named_stub("Slartibartfast");
    deliver_message(&h, &a, "Design the fjords of Norway", "");
    let m = HubMcp::for_hub(&h);

    let out = m.call("send_message", args(json!({"session": "Slartibartfast", "text": "Add a crinkly edge"}))).unwrap();
    assert_eq!(out, "Queued.");
    assert_eq!(d.interrupt_count(), 0);
    assert_eq!(d.delivered().len(), 1);

    end_turn(&h, &a);
    want_delivered(&a, &d, &["Design the fjords of Norway", "Add a crinkly edge"]);
}

#[test]
fn test_send_message_with_force_still_waits_behind_a_question_to_the_user() {
    let (_td, h, a, d) = named_stub("Ford Prefect");
    deliver_message(&h, &a, "Pack for the trip", "");
    ask_towel(&a);
    let m = HubMcp::for_hub(&h);

    let out = m.call("send_message", args(json!({"session": "Ford Prefect", "text": "Thumb a ride now", "force": true}))).unwrap();
    assert!(
        out.starts_with("Queued: Ford Prefect is waiting on the user's answer to a question") && out.contains("force"),
        "send_message said {out:?}"
    );
    let s = a.snapshot();
    assert_eq!(s.state, State::NeedsYou);
    assert_eq!(s.pending.len(), 1);
    assert_eq!(d.interrupt_count(), 0);
    assert!(d.answered().is_empty());
    assert_eq!(queued_texts(&s), vec!["Thumb a ride now"]);

    let picks = BTreeMap::from([("Which towel should Arthur pack?".into(), "Beach towel".into())]);
    answer_agent(&h, &a, "req_towel", true, false, &picks, "");
    end_turn(&h, &a);
    want_delivered(&a, &d, &["Pack for the trip", "Thumb a ride now"]);
}

#[test]
fn test_a_message_held_behind_a_background_prompt_reaches_the_agent_when_the_prompt_is_allowed() {
    let (_td, h, a, d) = named_stub("Slartibartfast");
    deliver_message(&h, &a, "Design the fjords of Norway", "");
    add_bg_sub(&a, "toolu_coast", "Crinkle the coastline");
    end_turn(&h, &a);
    assert_eq!(a.snapshot().state, State::Background);

    ask_bash(&a, "req_glacier", "melt glacier");
    let m = HubMcp::for_hub(&h);
    let out = m.call("send_message", args(json!({"session": "Slartibartfast", "text": "Add Africa next"}))).unwrap();
    assert!(out.starts_with("Queued: Slartibartfast is waiting on the user to allow"), "send_message said {out:?}");

    answer_agent(&h, &a, "req_glacier", true, false, &BTreeMap::new(), "");
    want_delivered(&a, &d, &["Design the fjords of Norway", "Add Africa next"]);
}

#[test]
fn test_send_message_with_the_text_under_another_name_is_refused() {
    let (_td, h, a, _d) = named_stub("Trillian");
    deliver_message(&h, &a, "Plot a course", "");
    end_turn(&h, &a);
    let m = HubMcp::with_base(&h, "http://x/mcp/", "disp");
    let res = rpc(
        &m,
        "/mcp/disp",
        "tools/call",
        json!({"name": "send_message", "arguments": {"session": "Trillian", "message": "Engage the Improbability Drive"}}),
    );
    let text = res.to_string();
    assert!(
        text.contains(r#""isError":true"#) && text.contains("send_message needs text") && text.contains("no parameter message"),
        "send_message without text replied {text}"
    );
}
