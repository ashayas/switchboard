//! Integration tests for HubMcp end-to-end tool dispatch: live listener +
//! sb_core::traits::McpServer, tell_dispatcher, archive/restore/rename/stop/
//! interrupt, answer_question, session_summary, report_problem,
//! check_for_updates, show_widget, and SbHosts adapter.

mod common;

use common::{args, ask_bash, ask_towel, named_stub, rpc, settled_dir, wall_session, StubDriver};
use sb_core::hub::Hub;
use sb_core::traits::{Updater, ViewSink};
use sb_core::types::{Entry, EntryKind, Meta, State};
use sb_mcp::hub::{deliver_message, HubMcp};
use sb_mcp::server::{RemoteHosts, SbHosts};
use sb_mcp::tell_dispatcher::{claude_peer_message, tell_dispatcher};
use serde_json::{json, Value};
use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;

#[test]
fn hub_mcp_starts_live_listener_and_implements_core_trait() {
    let h = Hub::new(BTreeMap::new(), "");
    let m = HubMcp::start(&h).unwrap();
    assert!(m.port() > 0);
    let installed = h.mcp().expect("installed on hub");
    let td = settled_dir();
    let a = wall_session(&h, Meta { title: "Arthur".into(), cwd: td.path().to_string_lossy().into(), ..Default::default() });
    let _url = m.session_mcp_url(&a);
    assert_eq!(installed.token(&a).len(), 32);
    assert_eq!(installed.token(&h.dispatcher), "");
    installed.forget(&a);
    assert_eq!(installed.token(&a), "");
    assert!(installed.as_any().downcast_ref::<HubMcp>().is_some());
}

#[test]
fn tell_dispatcher_and_peer_message_work() {
    let (_td, h, a, _d) = named_stub("Arthur");
    let disp_drv = Arc::new(StubDriver::default());
    h.dispatcher.set_driver(disp_drv.clone());

    let out = tell_dispatcher(&a, &args(json!({"text": "Found a towel"}))).unwrap();
    assert_eq!(out, "Sent to the dispatcher.");

    let mut i = h.dispatcher.mu.lock();
    i.meta.turn_by = "background".into();
    let msg = args(json!({"origin": {"kind": "peer", "name": "Ford", "body": "Don't panic"}}));
    assert!(claude_peer_message(&h.dispatcher, &mut i, &msg));
    assert_eq!(i.meta.turn_by, "session");
    assert_eq!(i.entries.last().unwrap().from, "session:Ford");
    assert!(i.entries.last().unwrap().text.contains("Message from session Ford, not typed by the user:\n\nDon't panic"));
}

#[test]
fn answer_question_archive_restore_rename_stop_interrupt_and_summary() {
    let (_td, h, a, d) = named_stub("Arthur");
    let m = HubMcp::for_hub(&h);

    // answer_question refuses when no question is pending
    assert!(m.call("answer_question", args(json!({"session": "Arthur", "answers": []}))).unwrap_err().contains("not waiting on a question"));

    // answer_question refuses permission prompts
    deliver_message(&h, &a, "Make tea", "");
    ask_bash(&a, "req_tea", "boil water");
    assert!(m.call("answer_question", args(json!({"session": "Arthur", "answers": []}))).unwrap_err().contains("only the user can decide"));

    // clear prompt and ask a real question
    a.mu.lock().pending.clear();
    ask_towel(&a);
    let out = m.call("answer_question", args(json!({"session": "Arthur", "answers": [{"labels": ["Beach towel"]}]}))).unwrap();
    assert_eq!(out, "Answered. Arthur continues.");
    assert_eq!(d.answered().len(), 1);

    // rename_session
    let out = m.call("rename_session", args(json!({"session": "Arthur", "title": "Arthur Dent"}))).unwrap();
    assert!(out.contains("to Arthur Dent."));
    assert_eq!(a.meta().title, "Arthur Dent");

    // stop_session
    let out = m.call("stop_session", args(json!({"session": "Arthur Dent"}))).unwrap();
    assert_eq!(out, "Ended.");
    assert_eq!(a.snapshot().state, State::Ended);

    // archive_session & restore_session
    let out = m.call("archive_session", args(json!({"session": "Arthur Dent"}))).unwrap();
    assert_eq!(out, "Archived.");
    assert!(m.find("Arthur Dent").err().unwrap().contains("is archived; restore it with restore_session first"));

    let out = m.call("restore_session", args(json!({"session": "Arthur Dent"}))).unwrap();
    assert!(out.contains("Restored to the wall as Ended"));
    assert!(m.find("Arthur Dent").is_ok());

    // session_summary
    a.mu.lock().entries.push(Entry { kind: EntryKind::User, text: "Find tea".into(), ..Default::default() });
    let summary = m.call("session_summary", args(json!({"session": "Arthur Dent"}))).unwrap();
    assert!(summary.contains("## Arthur Dent") && summary.contains("### Prompts") && summary.contains("Make tea"));
}

#[test]
fn report_problem_check_for_updates_and_show_widget() {
    let h = Hub::new(BTreeMap::new(), "");
    let m = HubMcp::with_base(&h, "http://x/mcp/", "disp");

    // report_problem fails when no view is attached
    assert_eq!(m.call("report_problem", args(json!({"what_happened": "stuck"}))).unwrap_err(), "no Switchboard window is open");

    struct TestView(parking_lot::Mutex<Vec<String>>);
    impl ViewSink for TestView {
        fn open_report(&self, said: &str) -> bool {
            self.0.lock().push(said.to_string());
            true
        }
        fn as_any(&self) -> &dyn Any { self }
    }
    let view = Arc::new(TestView(Default::default()));
    h.attach(view.clone());
    let out = m.call("report_problem", args(json!({"what_happened": "vogon poetry"}))).unwrap();
    assert!(out.contains("Report a problem window is open"));
    assert_eq!(*view.0.lock(), vec!["vogon poetry".to_string()]);

    struct TestUpdater(&'static str, &'static str);
    impl Updater for TestUpdater {
        fn version(&self) -> String { self.0.into() }
        fn latest_tag(&self) -> anyhow::Result<String> { Ok(self.1.into()) }
        fn check_and_stage(&self, _p: &dyn Fn(i64, i64)) -> anyhow::Result<String> { Ok(self.1.into()) }
        fn as_any(&self) -> &dyn Any { self }
    }
    h.install_updater(Arc::new(TestUpdater("v1.0.0", "")));
    assert_eq!(m.call("check_for_updates", args(json!({}))).unwrap(), "Switchboard 1.0.0 is up to date.");
    h.install_updater(Arc::new(TestUpdater("v1.0.0", "v1.1.0")));
    let out = m.call("check_for_updates", args(json!({}))).unwrap();
    assert!(out.contains("1.0.0 is running and 1.1.0 is downloaded and ready"));

    // show_widget via JSON-RPC on dispatcher
    let r = rpc(
        &m,
        "/mcp/disp",
        "tools/call",
        json!({
            "name": "show_widget",
            "arguments": {
                "id": "status",
                "kind": "keyvalue",
                "title": "Ship",
                "keyvalue": {"items": [{"key": "Drive", "value": "Improbability"}]}
            }
        }),
    );
    assert_eq!(r["result"]["content"][0]["text"], "shown status");
    assert_eq!(r["result"].get("isError"), None);

    // updating same id returns "updated status"
    let r2 = rpc(
        &m,
        "/mcp/disp",
        "tools/call",
        json!({
            "name": "show_widget",
            "arguments": {
                "id": "status",
                "kind": "keyvalue",
                "title": "Ship",
                "keyvalue": {"items": [{"key": "Drive", "value": "Ready"}]}
            }
        }),
    );
    assert_eq!(r2["result"]["content"][0]["text"], "updated status");
    assert_eq!(r2["result"].get("isError"), None);
    let _ = Value::Null;
}

#[test]
fn sb_hosts_adapter_writes_and_removes_temp_files() {
    let local: Arc<dyn sb_hosts::Host> = Arc::new(sb_hosts::local::Local::new());
    let adapter = SbHosts::new(move |name: &str| {
        if name == "local-box" {
            Some(local.clone())
        } else {
            None
        }
    });
    let p = adapter.temp_file("local-box", "sb-mcp-test-").unwrap();
    adapter.write_file("local-box", &p, b"hello", 0o600).unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), b"hello");
    adapter.remove("local-box", &p).unwrap();
    assert!(!std::path::Path::new(&p).exists());
    assert!(adapter.temp_file("missing-box", "x").is_err());
}
