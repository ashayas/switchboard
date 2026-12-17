use super::*;
use crate::testkit::Mock;

#[test]
fn the_cloud_reader_parses_what_claude_answers() {
    let r = parse_cloud_answer(br#"{"type":"control_response","response":{"subtype":"success","request_id":"r1","response":{"status":"ok","title":"Graph readers","waiting_connectors":[{"tool_use_id":"toolu_2","tool_name":"mcp__claude-code-remote__add_repo","id":"c1"}],"session":{"id":"session_1","status":"requires_action","last_event_at":"2026-12-03T04:48:42Z","summary":{"needs_action":"Approve attaching the repo"}}}}}"#).unwrap();
    let s = r.session.as_ref().unwrap();
    assert_eq!(s.status, "requires_action");
    assert_eq!(s.last_event_at, "2026-12-03T04:48:42Z");
    assert_eq!(s.summary.needs_action, "Approve attaching the repo");
    assert_eq!(r.waiting.len(), 1);
    assert_eq!(r.waiting[0].tool_use_id, "toolu_2");
    let r = parse_cloud_answer(br#"{"type":"control_response","response":{"subtype":"success","request_id":"r2","response":{"status":"ok","entries":[{"type":"user","uuid":"u1"}],"next_cursor":"c2"}}}"#).unwrap();
    assert_eq!(r.entries.len(), 1);
    assert_eq!(r.next_cursor, "c2");
    let e = parse_cloud_answer(br#"{"type":"control_response","response":{"subtype":"success","request_id":"r3","response":{"status":"unavailable","reason":"not_signed_in","message":"Sign in to read cloud sessions."}}}"#).unwrap_err();
    assert_eq!(e.to_string(), "Sign in to read cloud sessions.");
    let e = parse_cloud_answer(br#"{"type":"control_response","response":{"subtype":"error","request_id":"r4","error":"Unknown subtype get_cloud_session"}}"#).unwrap_err();
    assert!(e.to_string().contains("Unknown subtype"));
}

#[test]
fn a_refused_ref_says_why_without_the_clis_own_advice() {
    let out = "\x1b[2K Error: --ref main can't be used: the GitHub App is not set up for this repository, so the session would be seeded\r\nfrom your local working tree instead. Set up the GitHub integration at https://claude.ai/code, or drop --ref to seed from local HEAD.\r\n";
    let why = ref_refusal(&strip_terminal(out));
    assert_eq!(why.as_deref(), Some("the GitHub App is not set up for this repository, so the session would be seeded from your local working tree instead. Set up the GitHub integration at https://claude.ai/code."));
    assert!(ref_refusal("Created cloud session: Fix").is_none());
}

#[test]
fn the_cloud_starts_from_the_pushed_branch_or_the_default_branch() {
    let dir = std::env::temp_dir().join(format!("sb-cloud-ref-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let origin = dir.join("origin.git");
    let clone = dir.join("clone");
    let run = |d: &std::path::Path, args: &[&str]| {
        let st = Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t"]).args(args).current_dir(d).output().unwrap();
        assert!(st.status.success(), "{args:?} {}", String::from_utf8_lossy(&st.stderr));
    };
    run(&dir, &["init", "-q", "--bare", "-b", "trunk", origin.to_str().unwrap()]);
    run(&dir, &["clone", "-q", origin.to_str().unwrap(), clone.to_str().unwrap()]);
    run(&clone, &["commit", "-q", "--allow-empty", "-m", "first"]);
    run(&clone, &["push", "-q", "origin", "trunk"]);
    run(&clone, &["checkout", "-qb", "side"]);
    let c = clone.to_str().unwrap();
    assert_eq!(cloud_start_ref(c).unwrap(), "trunk", "an unpushed branch starts from the default");
    run(&clone, &["push", "-q", "origin", "side"]);
    assert_eq!(cloud_start_ref(c).unwrap(), "side");
    assert!(!remote_tip(c, "side").unwrap().is_empty());
    assert_eq!(remote_tip(c, "nope").unwrap(), "");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_codex_hand_off_picks_its_task_by_title_or_refuses_to_guess() {
    let t = |id: &str, title: &str| CodexTask { id: id.into(), title: title.into(), ..Default::default() };
    let two = [t("a", "Fix the login form"), t("b", "Write release notes")];
    assert_eq!(pick_codex_task(&two, "Write release notes\nfor 1.2").unwrap().id, "b");
    assert!(pick_codex_task(&two, "Something else").is_err());
    assert!(pick_codex_task(&[], "x").is_err());
    assert_eq!(pick_codex_task(&two[..1], "x").unwrap().id, "a");
}

#[test]
fn cloud_text_that_looks_like_a_flag_is_sent_as_text() {
    // The text goes on stdin for claude and after "--" for codex.
    let argv = cloud_send_argv("claude", "session_1");
    assert!(!argv.iter().any(|a| a.contains("please")));
    let argv = codex_exec_argv("codex", "env_1", "-v do the thing");
    assert_eq!(&argv[argv.len() - 2..], ["--", "-v do the thing"]);
}

#[test]
fn small_helpers() {
    assert_eq!(cloud_session_id("see https://claude.ai/code/session_01AbC now").as_deref(), Some("session_01AbC"));
    assert_eq!(last_line("  "), "it printed nothing");
    assert_eq!(last_line("a\r\nb sk-ant-xyz"), "a b [hidden]");
    assert_eq!(hand_off_text("p", "claude/x"), "p\n\nPush your work to the branch claude/x.");
    assert!(codex_task_finished("Ready"));
    assert!(!codex_task_finished("In progress"));
    assert!(!codex_task_finished(""));
    assert!(send_error(br#"{"ok":true}"#, None).is_none());
    assert_eq!(send_error(br#"{"ok":false,"error":"gone"}"#, None).unwrap(), "the follow up did not reach the cloud session: gone");
    assert_eq!(parse_codex_tasks(br#"{"tasks":[{"id":"t","url":"u","title":"x","status":"pending"}]}"#).unwrap()[0].id, "t");
    let set = CloudSettings { codex_repos: vec!["https://github.com/acme/app".into()], ..Default::default() };
    let key = |s: &str| s.trim_end_matches(".git").replace("https://", "");
    let ident = |s: &str| s.to_string();
    assert!(check_cloud_repo("codex", "/r", Some("https://github.com/acme/app.git"), &set, &key, &ident).is_ok());
    assert!(check_cloud_repo("codex", "/r", Some("https://github.com/acme/other"), &set, &key, &ident).is_err());
    assert_eq!(check_cloud_repo("claude", "/r", None, &set, &key, &ident).unwrap_err().to_string(), "/r has no origin remote");
    assert_eq!(CloudSettings::default().cap(), DEFAULT_CLOUD_CAP);
    assert_eq!(cloud_tool_summary("mcp__x", &json!({"owner": "o"})), r#"{"owner":"o"}"#);
}

fn entry(uuid: &str, typ: &str, content: Value) -> Value {
    json!({"uuid": uuid, "type": typ, "isSidechain": false, "message": {"role": typ, "content": content}})
}

fn read(a: &mut Mock, status: &str, entries: Option<Vec<Value>>, waiting: Vec<CloudPrompt>) -> CloudEvent {
    let s = CloudSession {
        status: status.into(),
        last_event_at: status.into(),
        summary: CloudSummary { status_detail: "The container ran out of disk.".into(), ..Default::default() },
    };
    let fresh = entries.is_some();
    apply_claude_cloud(a, &CloudRead { session: Some(s), waiting, entries: entries.unwrap_or_default(), fresh, err: None })
}

/// The driver half of TestACloudSessionsTranscriptAndStateReachItsTileAndTheDispatcher.
#[test]
fn a_cloud_sessions_transcript_and_state_reach_its_tile() {
    let mut a = Mock::default();
    a.cloud = CloudRef { kind: "claude".into(), id: "session_1".into(), url: "https://claude.ai/code/session_1".into(), status: "pending".into(), ..Default::default() };
    let count = |a: &Mock, kind: EntryKind, text: &str| a.entries.iter().filter(|e| e.kind == kind && e.text.contains(text)).count();
    let mut transcript = vec![
        entry("u1", "user", json!("make the walk faster\n\nPush your work to the branch claude/x.")),
        entry("u2", "assistant", json!([{"type": "text", "text": "Looking at the repo first."}])),
        entry("u3", "assistant", json!([{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "git status"}}])),
        entry("u4", "user", json!([{"type": "tool_result", "tool_use_id": "t1", "content": "On branch master"}])),
    ];
    assert_eq!(read(&mut a, "running", Some(transcript.clone()), vec![]), CloudEvent::Quiet);
    assert_eq!(a.state, State::Working);
    assert_eq!(count(&a, EntryKind::Assistant, "Looking at the repo"), 1);
    assert_eq!(count(&a, EntryKind::User, "make the walk faster"), 1);
    assert_eq!(count(&a, EntryKind::Tool, "git status"), 1);
    assert_eq!(a.texts(EntryKind::Note), vec!["Handed off to Claude Code on the web: https://claude.ai/code/session_1"]);

    transcript.push(entry("u5", "assistant", json!([{"type": "tool_use", "id": "t2", "name": "mcp__claude-code-remote__add_repo",
        "input": {"owner": "YeshID-inc", "repo": "yeshid-app", "access": "push"}}])));
    let ev = read(&mut a, "requires_action", Some(transcript.clone()),
        vec![CloudPrompt { tool_use_id: "t2".into(), tool_name: "mcp__claude-code-remote__add_repo".into() }]);
    assert_eq!(ev, CloudEvent::Needs);
    assert_eq!(a.state, State::NeedsYou);
    assert_eq!(a.pending.len(), 1);
    assert_eq!(a.pending[0].tool, "mcp__claude-code-remote__add_repo");
    assert!(a.pending[0].summary.contains("yeshid-app"));
    assert_eq!(a.activity, "Wants to run mcp__claude-code-remote__add_repo");
    assert_eq!(count(&a, EntryKind::Assistant, "Looking at the repo"), 1, "no repeats");
    assert_eq!(count(&a, EntryKind::Tool, "git status"), 1);
    assert_eq!(read(&mut a, "requires_action", None, vec![]), CloudEvent::Quiet, "one prompt is reported once");

    // cloudFollowedUp
    a.track.echo.push("go on".into());
    a.cloud.done = false;
    a.cloud.status = "pending".into();
    a.state = State::Working;
    a.pending.clear();
    transcript.extend([
        entry("u6", "user", json!("go on")),
        entry("u7", "user", json!([{"type": "tool_result", "tool_use_id": "t2", "content": "attached", "is_error": false}])),
        entry("u8", "assistant", json!([{"type": "text", "text": "Pushed the fix."}])),
    ]);
    read(&mut a, "running", Some(transcript), vec![]);
    assert_eq!(a.state, State::Working);
    assert!(a.pending.is_empty());
    assert_eq!(count(&a, EntryKind::User, "go on"), 0, "the echo is dropped; cloudFollowedUp adds the entry itself");
    assert!(a.track.open.is_empty());

    assert_eq!(read(&mut a, "idle", None, vec![]), CloudEvent::Finished);
    assert_eq!(a.state, State::Done);
    assert!(a.cloud.done);
    assert_eq!(count(&a, EntryKind::Assistant, "Pushed the fix."), 1);
    assert_eq!(read(&mut a, "idle", None, vec![]), CloudEvent::Quiet);

    assert_eq!(read(&mut a, "failed", None, vec![]), CloudEvent::Failed);
    assert_eq!(a.state, State::Failed);
    assert_eq!(a.err, "The container ran out of disk.");
    assert_eq!(read(&mut a, "failed", None, vec![]), CloudEvent::Quiet);

    apply_claude_cloud(&mut a, &CloudRead { err: Some("deadline".into()), ..Default::default() });
    assert_eq!(a.cloud.unread, "deadline");
}

#[test]
fn a_cloud_prompt_with_no_tool_in_the_transcript_still_needs_the_user() {
    let mut a = Mock { cloud: CloudRef { kind: "claude".into(), status: "running".into(), ..Default::default() }, ..Default::default() };
    let s = CloudSession { status: "requires_action".into(), summary: CloudSummary { needs_action: "Approve the network request".into(), ..Default::default() }, ..Default::default() };
    assert_eq!(apply_claude_cloud(&mut a, &CloudRead { session: Some(s), ..Default::default() }), CloudEvent::Needs);
    assert_eq!(a.state, State::NeedsYou);
    assert_eq!(a.pending[0].req_id, "cloud:Approve the network request");
    assert_eq!(a.pending[0].summary, "Approve the network request");
    assert_eq!(a.activity, "Wants to run");
}

#[test]
fn restored_cloud_states() {
    assert_eq!(restore_cloud("requires_action").0, State::Working);
    assert_eq!(restore_cloud("failed"), (State::Failed, "", "The cloud session failed."));
    assert_eq!(restore_cloud("").0, State::Done);
}


/// A fake claude for the control channel: answers initialize, one
/// session status and a two-page transcript.
fn fake_ctl_claude(dir: &std::path::Path) -> String {
    let bin = dir.join("claude");
    let script = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
  case "$line" in
    *'"subtype":"initialize"'*) printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{}}}\n' "$id" ;;
    *'"get_cloud_session_transcript"'*'"cursor":"c2"'*) printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"status":"ok","entries":[{"uuid":"u2","type":"assistant","message":{"content":[{"type":"text","text":"Two"}]}}],"next_cursor":""}}}\n' "$id" ;;
    *'"get_cloud_session_transcript"'*) printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"status":"ok","entries":[{"uuid":"u1","type":"user","message":{"content":"One"}}],"next_cursor":"c2"}}}\n' "$id" ;;
    *'"session_id":"gone"'*) printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"status":"unavailable","message":"No such session."}}}\n' "$id" ;;
    *'"get_cloud_session"'*) printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{"status":"ok","session":{"status":"running","last_event_at":"t1"}}}}\n' "$id" ;;
    *'"quit"'*) exit 3 ;;
  esac
done
"#;
    std::fs::write(&bin, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin.to_string_lossy().into_owned()
}

#[test]
fn the_control_channel_reads_status_and_every_transcript_page() {
    let dir = std::env::temp_dir().join(format!("sb-ctl-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let c = open_local_ctl(&fake_ctl_claude(&dir), &[]).unwrap();
    let r = c.read("session_1", "");
    assert!(r.err.is_none(), "{:?}", r.err);
    assert_eq!(r.session.as_ref().unwrap().status, "running");
    assert!(r.fresh);
    assert_eq!(r.entries.len(), 2);
    let r = c.read("session_1", "t1");
    assert!(!r.fresh && r.entries.is_empty(), "an unchanged session is not read again");
    assert_eq!(c.read("gone", "").err.as_deref(), Some("No such session."));
    let e = c.ask(json!({"subtype": "quit"})).unwrap_err();
    assert!(e.to_string().starts_with("claude exited without answering"), "{e}");
    c.close();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn claude_cloud_reads_the_new_session_from_its_terminal() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("sb-cloud-pty-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let args = dir.join("args");
    let fake = dir.join("claude");
    let script = format!(
        "#!/bin/sh\n[ -t 0 ] || {{ echo 'Error: --cloud requires an interactive terminal.'; exit 1; }}\nprintf '%s\\n' \"$@\" > {}\nprintf '\\033[1mCreated cloud session: Fix\\033[0m\\r\\nResume with: claude --teleport session_01Ab\\r\\nView: https://claude.ai/code/session_01Ab?from=cli&m=0\\r\\n'\ncat >/dev/null\n",
        args.display()
    );
    std::fs::write(&fake, script).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let d = dir.to_str().unwrap();
    let id = claude_cloud(fake.to_str().unwrap(), d, &[], "main", "fix the bug\n\nPush your work to the branch claude/x.", Duration::from_secs(120)).unwrap();
    assert_eq!(id, "session_01Ab");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let b = std::fs::read_to_string(&args).unwrap_or_default();
        if b == "--ref\nmain\n--cloud\nfix the bug\n\nPush your work to the branch claude/x.\n" {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "claude ran with {b:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    let fail = dir.join("failing");
    std::fs::write(&fail, "#!/bin/sh\necho 'Not logged in'\n").unwrap();
    std::fs::set_permissions(&fail, std::fs::Permissions::from_mode(0o755)).unwrap();
    let e = claude_cloud(fail.to_str().unwrap(), d, &[], "main", "x", Duration::from_secs(120)).unwrap_err();
    assert!(e.to_string().contains("Not logged in"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}
