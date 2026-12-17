//! Port of mcp_test.go.

mod common;

use common::{args, git, on_wall, rpc, settled_dir, test_repo, tool_names, ui_named, ui_tools_fixture, wall_session};
use sb_core::hub::Hub;
use sb_core::types::{Meta, State};
use sb_mcp::hub::HubMcp;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

#[test]
fn test_the_dispatcher_removes_a_stopped_session_and_refuses_others() {
    let td = settled_dir();
    let path = td.path().join("state.json");
    let h = Hub::new(BTreeMap::new(), &path.to_string_lossy());
    let m = HubMcp::for_hub(&h);

    let d1 = settled_dir();
    let d2 = settled_dir();
    let plain = wall_session(&h, Meta { title: "Marvin".into(), cwd: d1.path().to_string_lossy().into(), ..Default::default() });
    let busy = wall_session(&h, Meta { title: "Deep Thought".into(), cwd: d2.path().to_string_lossy().into(), ..Default::default() });
    busy.mu.lock().state = State::Working;
    h.save();

    let err = m.call("remove_session", args(json!({"session": "Agrajag"}))).unwrap_err();
    assert!(err.contains("no session matches"), "unknown name: {err}");

    let err = m.call("remove_session", args(json!({"session": "Deep Thought"}))).unwrap_err();
    assert!(err.contains("Working"), "working session: {err}");
    assert!(on_wall(&h, &busy), "a working session was removed");

    m.call("remove_session", args(json!({"session": "Marvin"}))).unwrap();
    assert!(!on_wall(&h, &plain), "the stopped session is still on the wall");

    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(!saved.contains(&plain.meta().id) && saved.contains(&busy.meta().id), "saved state after remove: {saved}");
}

#[test]
fn test_removing_a_worktree_session_drops_a_clean_worktree_and_refuses_one_with_work() {
    let (_repo_td, dir) = test_repo();
    let home = settled_dir();
    let state_td = settled_dir();
    let h = Hub::new(BTreeMap::new(), &state_td.path().join("state.json").to_string_lossy());
    let m = HubMcp::for_hub(&h);
    let direct = sb_repo::Direct::default();

    let make_session = |title: &str| {
        let added = direct.add_worktree(&dir.to_string_lossy(), &home.path().to_string_lossy(), title, "").unwrap();
        let a = wall_session(
            &h,
            Meta {
                title: title.into(),
                cwd: added.path.clone(),
                repo: direct.root(&dir.to_string_lossy()),
                worktree: added.path.clone(),
                work_branch: added.branch.clone(),
                ..Default::default()
            },
        );
        let id = a.meta().id;
        direct.checkpoint(&added.path, &sb_repo::checkpoint_ref(&id, 0)).unwrap();
        let meta = a.meta();
        (a, meta)
    };
    let branch_there = |b: &str| !git(&dir, &[], &["branch", "--list", b]).unwrap_or_default().is_empty();
    let refs_of = |id: &str| git(&dir, &[], &["for-each-ref", &format!("refs/switchboard/checkpoints/{id}/")]).unwrap_or_default();

    let (clean, cm) = make_session("heart-of-gold");
    let (dirty, dm) = make_session("vogon-poetry");
    std::fs::write(Path::new(&dm.cwd).join("towel.txt"), "mine").unwrap();

    let err = m.call("remove_session", args(json!({"session": "vogon-poetry"}))).unwrap_err();
    assert!(err.contains("1 uncommitted change"), "dirty worktree: {err}");
    assert!(
        on_wall(&h, &dirty)
            && branch_there(&dm.work_branch)
            && !refs_of(&dm.id).is_empty()
            && std::fs::read_to_string(Path::new(&dm.cwd).join("towel.txt")).unwrap() == "mine",
        "refusing a dirty worktree changed something"
    );

    m.call("remove_session", args(json!({"session": "heart-of-gold"}))).unwrap();
    assert!(!on_wall(&h, &clean), "the clean session is still on the wall");
    assert!(!Path::new(&cm.cwd).exists() && !branch_there(&cm.work_branch), "the clean worktree or its branch is still there");
    assert!(refs_of(&cm.id).is_empty(), "the checkpoint refs are still there");
}

#[test]
fn test_the_dispatcher_alone_lists_and_calls_the_interface_tools() {
    let (w, _) = ui_tools_fixture();
    let m = HubMcp::with_base(&w.h, "http://x/mcp/", "disp");
    w.h.install_mcp(m.clone());
    let session = m.server.session_url(&w.arthur).trim_start_matches("http://x").to_string();
    let ui_tools = ["get_ui", "save_ui", "use_ui", "delete_ui"];

    let disp = tool_names(&rpc(&m, "/mcp/disp", "tools/list", Value::Null));
    let sess = tool_names(&rpc(&m, &session, "tools/list", Value::Null));
    for n in ui_tools {
        assert!(disp.iter().any(|x| x == n), "the dispatcher's server lists {disp:?}, without {n}");
        assert!(!sess.iter().any(|x| x == n), "a session's server lists {n}");
    }

    let call = |path: &str, name: &str, arguments: Value| -> (String, bool) {
        let r = rpc(&m, path, "tools/call", json!({"name": name, "arguments": arguments}));
        let res = &r["result"];
        let text = res["content"][0]["text"].as_str().unwrap_or("").to_string();
        let bad = res["isError"].as_bool().unwrap_or(false);
        (text, bad)
    };

    let (text, bad) = call("/mcp/disp", "save_ui", json!({"interface": ui_named("Earth")}));
    assert!(!bad && w.h.settings().interface == "Earth", "save_ui: {text:?}");

    let (text, bad) = call("/mcp/disp", "get_ui", json!({"name": "Earth"}));
    assert!(!bad && text.contains("Don't Panic"), "get_ui: {text:?}");

    let (text, bad) = call("/mcp/disp", "use_ui", json!({"name": "Default"}));
    assert!(!bad && w.h.settings().interface.is_empty(), "use_ui: {text:?}");

    let (text, bad) = call("/mcp/disp", "delete_ui", json!({"name": "Earth"}));
    assert!(!bad && w.h.settings().interfaces.is_empty(), "delete_ui: {text:?}");

    for n in ui_tools {
        let (_, bad) = call(&session, n, json!({"name": "Earth", "interface": ui_named("Earth")}));
        assert!(bad, "a session called {n}");
    }
    assert!(w.h.settings().interfaces.is_empty(), "a session's call saved an interface");
}
