use crate::claude::*;
use crate::shim::{EntryKind, Image, Meta, Pending, State};
use crate::session::Session;
use crate::testkit::Mock;
use serde_json::json;
use std::collections::BTreeMap;

fn sv(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn claude_args_new_and_resumed() {
    let mut m = Meta { id: "abc".into(), mode: "plan".into(), model: "opus".into(), effort: "high".into(), ..Default::default() };
    let base = sv(&["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
        "--replay-user-messages", "--permission-prompt-tool", "stdio"]);
    let mut want = base.clone();
    want.extend(sv(&["--permission-mode", "plan", "--model", "opus", "--effort", "high", "--mcp-config", "/tmp/x.json", "--session-id", "abc"]));
    assert_eq!(claude_args(&m, &sv(&["--mcp-config", "/tmp/x.json"])), want);
    m = Meta { id: "abc".into(), launched: true, about: Some(Default::default()), ..Default::default() };
    let mut want = base;
    want.extend(sv(&["--strict-mcp-config", "--disallowedTools", TALK_BLOCKED, "--resume", "abc"]));
    assert_eq!(claude_args(&m, &[]), want);
    assert_eq!(mcp_config_arg(&sv(&["a", "--mcp-config", "f"])), Some("f"));
}

#[test]
fn user_message_with_and_without_images() {
    assert_eq!(user_message("hi", &[]), json!({"type":"user","message":{"role":"user","content":"hi"}}));
    let im = Image { kind: "image/png".into(), data: b"ab".to_vec(), ..Default::default() };
    assert_eq!(
        user_message("look", &[im]),
        json!({"type":"user","message":{"role":"user","content":[
            {"type":"image","source":{"type":"base64","media_type":"image/png","data":"YWI="}},
            {"type":"text","text":"look"}]}})
    );
}

#[test]
fn control_requests() {
    let r = control_request(interrupt_request());
    assert_eq!(r["type"], "control_request");
    assert_eq!(r["request_id"].as_str().unwrap().len(), 36);
    assert_eq!(r["request"], json!({"subtype":"interrupt"}));
    assert_eq!(set_mode_request("acceptEdits"), json!({"subtype":"set_permission_mode","mode":"acceptEdits"}));
    let [a, b] = set_effort_requests("low");
    assert_eq!(a, json!({"subtype":"apply_flag_settings","settings":{"effortLevel":"low"}}));
    assert_eq!(b, json!({"subtype":"get_settings"}));
}

fn pending() -> Pending {
    Pending {
        req_id: "r1".into(),
        tool: "Bash".into(),
        input: crate::util::as_map(&json!({"command": "make test"})),
        suggestions: vec![json!({"type": "addRules", "rules": [{"toolName": "Bash"}], "destination": "localSettings"}), json!("junk")],
        can_always: true,
        ..Default::default()
    }
}

#[test]
fn answer_allow_once_always_deny_and_questions() {
    let p = pending();
    let once = answer_response(&p, true, false, None, "");
    assert_eq!(once, json!({"type":"control_response","response":{"subtype":"success","request_id":"r1",
        "response":{"behavior":"allow","updatedInput":{"command":"make test"}}}}));
    let always = answer_response(&p, true, true, None, "");
    assert_eq!(always["response"]["response"]["updatedPermissions"],
        json!([{"type":"addRules","rules":[{"toolName":"Bash"}],"destination":"session"}]));
    let deny = answer_response(&p, false, false, None, "");
    assert_eq!(deny["response"]["response"], json!({"behavior":"deny","message":"The user declined this."}));
    let deny = answer_response(&p, false, true, None, "use make check");
    assert_eq!(deny["response"]["response"], json!({"behavior":"deny","message":"use make check"}));
    let q = Pending { req_id: "r2".into(), tool: "AskUserQuestion".into(), input: crate::util::as_map(&json!({"questions":[{"question":"Which?"}]})), ..Default::default() };
    let mut answers = BTreeMap::new();
    answers.insert("Which?".to_string(), "Blue".to_string());
    let r = answer_response(&q, true, false, Some(&answers), "");
    assert_eq!(r["response"]["response"]["updatedInput"], json!({"questions":[{"question":"Which?"}],"answers":{"Which?":"Blue"}}));
    let empty = Pending { req_id: "r3".into(), ..Default::default() };
    assert_eq!(answer_response(&empty, true, false, None, "")["response"]["response"]["updatedInput"], json!({}));
}

#[test]
fn summaries_and_stations() {
    assert_eq!(claude_summary("Bash", &json!({"command": "ls\nrm"})), "ls …");
    assert_eq!(claude_summary("Grep", &json!({"pattern": "x"})), "x");
    assert_eq!(claude_summary("Skill", &json!({"skill": "pdf"})), "pdf");
    assert_eq!(claude_summary("mcp__x__y", &json!({"query": "q", "url": "u"})), "q");
    assert_eq!(claude_summary("AskUserQuestion", &json!({"description": "d"})), "");
    assert_eq!(claude_station("Bash", &json!({"command": "cargo test"})), "Test");
    assert_eq!(claude_station("Monitor", &json!({})), "Run");
    assert_eq!(claude_station("Write", &json!({})), "Code");
    assert_eq!(claude_station("Glob", &json!({})), "Read");
    assert_eq!(claude_station("Task", &json!({})), "Think");
    assert_eq!(result_text(&json!([{"type":"text","text":"a"},{"type":"image"},{"text":"b"}])), "a\nb\n");
    assert_eq!(result_text(&json!(3)), "");
}

#[test]
fn project_dirs_slug_the_folder() {
    assert_eq!(claude_project_dir_in("/h/.claude", "/Users/me/my.app"), "/h/.claude/projects/-Users-me-my-app");
    assert_eq!(claude_project_dir_on("~/.claude/", "/w/a_b"), "~/.claude/projects/-w-a-b");
}

/// The lines the fake agent writes for one turn, applied in order.
#[test]
fn a_turn_with_a_permission_prompt() {
    let mut a = Mock { state: State::Starting, ..Default::default() };
    assert!(apply(&mut a, true, &json!({"type":"system","subtype":"init","session_id":"s"})));
    assert_eq!(a.written[0]["request"]["subtype"], "get_settings");
    assert_eq!(a.state, State::Working);
    apply(&mut a, true, &json!({"type":"assistant","message":{"content":[
        {"type":"thinking"},
        {"type":"tool_use","id":"e1","name":"Bash","input":{"command":"make test","run_in_background":true}}]}}));
    assert_eq!(a.shell, vec![("e1".to_string(), "make test".to_string())]);
    assert!(a.entries[0].bg);
    assert_eq!(a.activity, "Bash make test");
    assert!(apply(&mut a, true, &json!({"type":"user","message":{"content":[
        {"type":"tool_result","tool_use_id":"e1","content":[{"type":"text","text":"ok"}]}]}})));
    assert_eq!(a.events, vec!["end e1 false ok"]);
    assert_eq!(a.diffs, vec!["edit e1 Bash", "patch e1"]);
    assert!(apply(&mut a, true, &json!({"type":"control_request","request_id":"r1","request":{
        "subtype":"can_use_tool","tool_name":"Bash","input":{"command":"rm -rf x"},
        "permission_suggestions":[{"type":"addRules"}]}})));
    assert_eq!(a.pending.len(), 1);
    let p = &a.pending[0];
    assert_eq!((p.req_id.as_str(), p.tool.as_str(), p.summary.as_str(), p.can_always), ("r1", "Bash", "rm -rf x", true));
    assert_eq!(a.state, State::NeedsYou);
    assert!(!apply(&mut a, true, &json!({"type":"control_request","request_id":"r9","request":{"subtype":"hook_callback"}})));
    assert_eq!(a.written[1], json!({"type":"control_response","response":{"subtype":"error","request_id":"r9","error":"switchboard does not handle hook_callback"}}));
    apply(&mut a, true, &json!({"type":"assistant","message":{"content":[{"type":"text","text":"done"}]}}));
    assert!(apply(&mut a, true, &json!({"type":"result","subtype":"success","total_cost_usd":0.25})));
    assert_eq!(a.cost, 0.25);
    assert_eq!(a.turn_ends, vec![""]);
    assert_eq!(a.texts(EntryKind::Assistant), vec!["done"]);
}

#[test]
fn ask_user_question_and_errors() {
    let mut a = Mock::default();
    apply(&mut a, true, &json!({"type":"assistant","message":{"content":[
        {"type":"tool_use","id":"q1","name":"AskUserQuestion","input":{"questions":[
            {"question":"Colour?","header":"C","options":[{"label":"Blue","description":"b"}],"multiSelect":false}]}}]}}));
    assert_eq!(a.entries[0].questions[0].options[0].label, "Blue");
    apply(&mut a, true, &json!({"type":"control_request","request_id":"r2","request":{
        "subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Colour?","options":null}]}}}));
    assert_eq!(a.pending[0].questions[0].question, "Colour?");
    assert!(!a.pending[0].can_always);
    apply(&mut a, true, &json!({"type":"result","subtype":"error_during_execution","is_error":true}));
    assert_eq!(a.turn_ends, vec!["error_during_execution"]);
    apply(&mut a, true, &json!({"type":"result","is_error":true,"result":"You've hit your limit"}));
    assert_eq!(a.events.last().unwrap(), "limit 42 You've hit your limit");
}

#[test]
fn effort_echo_and_replayed_user_messages() {
    let mut a = Mock::default();
    let resp = json!({"type":"control_response","response":{"subtype":"success","response":{"applied":{"effort":"high"}}}});
    assert!(apply(&mut a, true, &resp));
    assert!(!apply(&mut a, true, &resp));
    assert_eq!(a.effort_seen, "high");
    let echo = json!({"type":"user","isReplay":true,"message":{"role":"user","content":"x"}});
    assert!(!apply(&mut a, true, &echo));
    a.unread = 1;
    assert!(apply(&mut a, true, &echo));
    a.replaying = true;
    a.unread = 1;
    assert!(!apply(&mut a, true, &echo));
}

#[test]
fn subagents_and_background_tasks() {
    let mut a = Mock::default();
    apply(&mut a, true, &json!({"type":"assistant","message":{"content":[
        {"type":"tool_use","id":"t1","name":"Task","input":{"description":"Find it"}}]}}));
    assert_eq!(a.subs["t1"].desc, "Find it");
    apply(&mut a, true, &json!({"type":"assistant","parent_tool_use_id":"t1","message":{"content":[
        {"type":"tool_use","name":"Grep","input":{"pattern":"towel"}}]}}));
    assert_eq!(a.subs["t1"].activity, "Grep towel");
    apply(&mut a, true, &json!({"type":"user","parent_tool_use_id":"t1"}));
    assert_eq!(a.events, vec!["changes-soon"]);
    apply(&mut a, true, &json!({"type":"user","tool_use_result":{"isAsync":true,"agentId":"ag"},"message":{"content":[
        {"type":"tool_result","tool_use_id":"t1","content":"Output is being written to: /tmp/o.txt."}]}}));
    let s = &a.subs["t1"];
    assert!(s.bg);
    assert_eq!((s.agent.as_str(), s.out.as_str()), ("ag", "/tmp/o.txt"));
    // A backgrounded bash command becomes a sub.
    apply(&mut a, true, &json!({"type":"assistant","message":{"content":[
        {"type":"tool_use","id":"b1","name":"Monitor","input":{"command":"tail -f log"}}]}}));
    assert!(apply(&mut a, true, &json!({"type":"system","subtype":"task_started","tool_use_id":"b1","task_type":"local_bash","is_backgrounded":true,"task_id":"k1","description":"tail"})));
    assert_eq!(a.subs["b1"].kind, "monitor");
    assert_eq!(a.subs["b1"].cmd, "tail -f log");
    assert!(a.events.contains(&"sub-started monitor tail".to_string()));
    a.turn_end("");
    assert_eq!(a.state, State::Background);
    assert!(apply(&mut a, true, &json!({"type":"system","subtype":"task_notification","tool_use_id":"b1"})));
    assert_eq!(a.state, State::Working);
    a.state = State::Background;
    assert!(apply(&mut a, true, &json!({"type":"system","subtype":"background_tasks_changed","tasks":[]})));
    assert!(!a.subs.contains_key("b1"));
    assert!(a.subs.contains_key("t1"), "t1 has no task id");
    assert!(!apply(&mut a, true, &json!({"type":"system","subtype":"task_started","tool_use_id":"z","task_type":"local_bash"})));
    assert!(!apply(&mut a, true, &json!({"type":"system","subtype":"task_started","tool_use_id":"z","task_type":"local_agent","owned_by_subagent":true})));
}

#[test]
fn replay_a_transcript() {
    let mut a = Mock { state: State::Working, ..Default::default() };
    let lines = [
        json!({"type":"user","timestamp":"2026-01-01T00:00:00Z","message":{"role":"user","content":"Find the question"}}),
        json!({"type":"user","isMeta":true,"message":{"content":"meta"}}),
        json!({"type":"user","message":{"content":"<command-name>/x</command-name>"}}),
        json!({"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"side"}]}}),
        json!({"type":"assistant","timestamp":"2026-01-01T00:00:05Z","message":{"content":[{"type":"text","text":"42"},
            {"type":"tool_use","id":"t9","name":"Task","input":{"description":"sub"}}]}}),
        json!({"type":"user","message":{"content":[{"type":"image","source":{"data":"YWI="}},{"type":"text","text":"see"}]}}),
        json!({"type":"attachment","attachment":{"type":"queued_command","commandMode":"prompt","prompt":"queued one"}}),
        json!({"type":"system","subtype":"compact_boundary"}),
        json!({"type":"user","timestamp":"2026-01-01T00:01:00Z","message":{"content":"late"}}),
    ];
    let mut b = Vec::new();
    for l in &lines {
        b.extend(serde_json::to_vec(l).unwrap());
        b.push(b'\n');
    }
    b.extend(b"not json\n");
    replay_until(&mut a, &b, Some(1_767_225_660_000_000_000));
    assert_eq!(a.texts(EntryKind::User), vec!["Find the question", "see", "queued one"]);
    assert_eq!(a.texts(EntryKind::Assistant), vec!["42"]);
    assert!(a.subs.is_empty(), "replay starts no subagents");
    assert_eq!(a.entries[3].images.len(), 1);
    assert_eq!(a.at[1], 1_767_225_605_000_000_000);
    assert_eq!(a.state, State::Ended);
    assert!(!a.replaying);
    assert_eq!(a.events, vec!["compacted"]);
}

#[test]
fn conversation_reset_only_for_the_dispatcher() {
    let mut a = Mock::default();
    a.say("x");
    assert!(!apply(&mut a, true, &json!({"type":"conversation_reset"})));
    a.dispatcher = true;
    assert!(apply(&mut a, true, &json!({"type":"conversation_reset"})));
    assert!(a.entries.is_empty());
    apply(&mut a, false, &json!({"type":"system","subtype":"init","session_id":"s2"}));
    assert_eq!(a.adopted, "s2");
    assert!(a.written.is_empty(), "no get_settings without a process");
}
