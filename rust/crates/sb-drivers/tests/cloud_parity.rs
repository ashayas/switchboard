//! Ports of `cloud_test.go` (13 tests) and `cloud_claude_test.go` (5 tests).

use sb_core::agent::Agent;
use sb_core::hub::Hub;
use sb_core::time::GoTime;
use sb_core::types::{CloudRef, Entry, EntryKind, Meta, State};
use sb_drivers::cloud::{
    self, apply_cloud_read, bring_back, check_cloud, claude_cloud, cloud_approval_key_for_dir,
    cloud_followed_up, cloud_send, cloud_start_ref, cloud_status_line, parse_cloud_answer,
    pick_codex_task, ref_refusal, resolve_cloud_account, same_remote, start_cloud,
    start_cloud_with, strip_terminal, CloudPrompt, CloudRead, CloudSession, CloudSummary,
    CodexTask,
};
use sb_drivers::lifecycle;
use sb_drivers::local_host::LocalHosts;
use sb_drivers::Factory;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sb-cloud-{tag}-{}-{}", std::process::id(), sb_drivers::util::new_id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn git_run(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.email=t@t", "-c", "user.name=t"])
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn push_notes(a: &Agent) -> usize {
    a.snapshot()
        .entries
        .iter()
        .filter(|e| e.kind == EntryKind::Note && e.text.contains("pushed branch"))
        .count()
}

fn cloud_entry(uuid: &str, typ: &str, content: Value) -> Value {
    json!({"uuid": uuid, "type": typ, "isSidechain": false, "message": {"role": typ, "content": content}})
}

fn fake_cloud_codex(dir: &Path, list_fails_after: bool) -> (String, PathBuf) {
    let tasks = dir.join("tasks");
    let fail = if list_fails_after {
        r#"[ -s "$tasks" ] && { echo "network down" >&2; exit 1; };"#
    } else {
        ""
    };
    let script = format!(
        r#"#!/bin/sh
tasks='{}'
case "$1 $2" in
"cloud list") {} printf '{{"tasks":[' ; sep=''; while IFS='|' read -r id title; do printf '%s{{"id":"%s","url":"https://x/%s","title":"%s","status":"pending"}}' "$sep" "$id" "$id" "$title"; sep=','; done < "$tasks" 2>/dev/null; printf ']}}\n' ;;
"cloud exec") for last in "$@"; do :; done; echo "task_1|$last" >> "$tasks" ;;
esac
"#,
        tasks.display(),
        fail
    );
    let bin = dir.join("codex");
    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    (bin.to_string_lossy().into_owned(), tasks)
}

fn codex_repo(tag: &str) -> PathBuf {
    let dir = tmp_dir(tag);
    git_run(&dir, &["init", "-q"]);
    git_run(&dir, &["remote", "add", "origin", "https://github.com/acme/app.git"]);
    dir
}

// ---------------------------------------------------------------------------
// cloud_test.go ports

#[test]
fn a_claude_hand_off_starts_a_cloud_session_notices_its_branch_and_brings_it_back() {
    let root = tmp_dir("claude-ho");
    let origin = root.join("origin.git");
    let clone = root.join("clone");
    let other = root.join("other");
    git_run(&root, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]);
    git_run(&root, &["clone", "-q", origin.to_str().unwrap(), clone.to_str().unwrap()]);
    git_run(&clone, &["commit", "-q", "--allow-empty", "-m", "init"]);
    git_run(&clone, &["push", "-q", "origin", "main"]);

    // Use a harmless script as claude binary for the local brought-back session.
    let fake_claude = root.join("claude");
    std::fs::write(&fake_claude, "#!/bin/sh\necho '{\"type\":\"system\",\"subtype\":\"init\"}'\ncat >/dev/null\n").unwrap();
    std::fs::set_permissions(&fake_claude, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut bins = BTreeMap::new();
    bins.insert("claude".into(), fake_claude.to_string_lossy().into_owned());
    let h = Hub::new(bins, "");
    h.install_hosts(LocalHosts::new(&h));
    h.install_drivers(Arc::new(Factory::new(&h)));

    let captured = Arc::new(Mutex::new((String::new(), String::new())));
    let cap2 = captured.clone();
    let a = start_cloud_with(
        &h,
        Meta { cwd: clone.to_string_lossy().into_owned(), mode: "default".into(), ..Default::default() },
        "fix the bug",
        &move |_bin, _dir, _env, start_ref, text, _timeout| {
            *cap2.lock().unwrap() = (text.to_string(), start_ref.to_string());
            Ok("session_01X".into())
        },
    )
    .unwrap();

    let (sent, from) = captured.lock().unwrap().clone();
    let want = a.snapshot().meta.cloud.as_ref().unwrap().want.clone();
    assert!(sent.starts_with("fix the bug") && sent.contains(&want) && want.starts_with("claude/switchboard-"), "sent={sent:?}, want={want:?}");
    assert_eq!(from, "main");
    let c = a.snapshot().meta.cloud.unwrap();
    assert_eq!(c.id, "session_01X");
    assert!(!c.done);
    assert_eq!(a.snapshot().state, State::Working);
    assert!(a.snapshot().cost_unknown);

    check_cloud(&h, &a);
    assert!(a.snapshot().meta.cloud.unwrap().branch.is_empty());

    git_run(&root, &["clone", "-q", origin.to_str().unwrap(), other.to_str().unwrap()]);
    git_run(&other, &["checkout", "-qb", "claude/someone-else"]);
    git_run(&other, &["commit", "-q", "--allow-empty", "-m", "not ours"]);
    git_run(&other, &["push", "-q", "origin", "claude/someone-else"]);
    check_cloud(&h, &a);
    assert!(a.snapshot().meta.cloud.unwrap().branch.is_empty(), "took another session's branch");

    git_run(&other, &["checkout", "-qb", &want]);
    git_run(&other, &["commit", "-q", "--allow-empty", "-m", "fixed"]);
    git_run(&other, &["push", "-q", "origin", &want]);
    check_cloud(&h, &a);
    assert_eq!(a.snapshot().meta.cloud.unwrap().branch, want);

    let msg = bring_back(&h, &a).unwrap();
    assert!(msg.contains(&want), "{msg}");
    let local = h.agents().into_iter().find(|b| !Arc::ptr_eq(b, &a)).expect("no local session");
    assert!(local.snapshot().meta.cloud.is_none());
    let local_cwd = PathBuf::from(local.snapshot().meta.cwd);
    assert_eq!(git_run(&local_cwd, &["log", "-1", "--format=%s"]), "fixed");
    let want_repo = sb_repo::Direct::default().root(clone.to_str().unwrap());
    assert_eq!(local.snapshot().meta.repo, want_repo);
    lifecycle::stop(&local);
    let _ = git_run(&clone, &["worktree", "remove", "--force", local_cwd.to_str().unwrap()]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn two_codex_hand_offs_at_once_track_their_own_tasks() {
    let dir = tmp_dir("two-codex");
    let tasks = dir.join("tasks");
    let fake = dir.join("codex");
    let script = format!(
        r#"#!/bin/sh
tasks='{}'
case "$1 $2" in
"cloud list") printf '{{"tasks":[' ; sep=''; while IFS='|' read -r id title; do printf '%s{{"id":"%s","url":"https://x/%s","title":"%s","status":"pending"}}' "$sep" "$id" "$id" "$title"; sep=','; done < "$tasks" 2>/dev/null; printf ']}}\n' ;;
"cloud exec") sleep 0.2; for last in "$@"; do :; done; echo "task_$(date +%s%N)_$$|$last" >> "$tasks" ;;
esac
"#,
        tasks.display()
    );
    std::fs::write(&fake, script).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

    let repo_dir = codex_repo("two-codex-repo");
    let mut bins = BTreeMap::new();
    bins.insert("codex".into(), fake.to_string_lossy().into_owned());
    let h = Hub::new(bins, "");
    {
        let mut i = h.mu.lock();
        i.settings.cloud.codex_env = "env_1".into();
        i.settings.cloud.codex_repos = vec!["git@github.com:acme/app.git".into()];
        i.settings.cloud.cap = 5;
    }
    let h1 = h.clone();
    let h2 = h.clone();
    let r1 = repo_dir.to_string_lossy().into_owned();
    let r2 = r1.clone();
    let t1 = std::thread::spawn(move || {
        start_cloud(&h1, Meta { provider: "codex".into(), cwd: r1, ..Default::default() }, "first task")
            .unwrap()
            .snapshot()
            .meta
            .cloud
            .unwrap()
            .id
    });
    let t2 = std::thread::spawn(move || {
        start_cloud(&h2, Meta { provider: "codex".into(), cwd: r2, ..Default::default() }, "second task")
            .unwrap()
            .snapshot()
            .meta
            .cloud
            .unwrap()
            .id
    });
    let id1 = t1.join().unwrap();
    let id2 = t2.join().unwrap();
    assert!(!id1.is_empty() && !id2.is_empty() && id1 != id2, "ids=({id1:?}, {id2:?})");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&repo_dir);
}

#[test]
fn a_codex_hand_off_picks_its_task_by_title_or_refuses_to_guess() {
    let two = vec![
        CodexTask { id: "a".into(), title: "Fix the login form".into(), ..Default::default() },
        CodexTask { id: "b".into(), title: "Write release notes".into(), ..Default::default() },
    ];
    assert_eq!(pick_codex_task(&two, "Write release notes\nfor 1.2").unwrap().id, "b");
    assert!(pick_codex_task(&two, "Something else").is_err());
}

#[test]
fn cloud_text_that_looks_like_a_flag_is_sent_as_text() {
    let dir = tmp_dir("flagtext");
    let args_file = dir.join("args");
    let in_file = dir.join("stdin");
    let fake = dir.join("claude");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat > '{}'\necho '{{\"ok\":true}}'\n",
            args_file.display(),
            in_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut bins = BTreeMap::new();
    bins.insert("claude".into(), fake.to_string_lossy().into_owned());
    let h = Hub::new(bins, "");
    let a = lifecycle::new_agent(
        &h,
        Meta {
            title: "cloud".into(),
            cwd: dir.to_string_lossy().into_owned(),
            cloud: Some(CloudRef { kind: "claude".into(), id: "session_1".into(), ..Default::default() }),
            ..Default::default()
        },
    );
    cloud_send(&h, &a, "--dangerously-skip-permissions please").unwrap();
    let args = std::fs::read_to_string(&args_file).unwrap();
    let stdin = std::fs::read_to_string(&in_file).unwrap();
    assert!(!args.contains("please") && stdin.contains("--dangerously-skip-permissions please"));

    let codex_args = dir.join("codex-args");
    let codex = dir.join("codex");
    std::fs::write(
        &codex,
        format!(
            "#!/bin/sh\ncase \"$1 $2\" in\n\"cloud exec\") printf '%s\\n' \"$@\" > '{}'; echo 't|x' > '{}/tasks' ;;\n\"cloud list\") if [ -f '{}/tasks' ]; then echo '{{\"tasks\":[{{\"id\":\"t\",\"url\":\"https://x/t\",\"title\":\"x\",\"status\":\"pending\"}}]}}'; else echo '{{\"tasks\":[]}}'; fi ;;\nesac\n",
            codex_args.display(),
            dir.display(),
            dir.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
    let repo_dir = codex_repo("flagtext-repo");
    let mut bins2 = BTreeMap::new();
    bins2.insert("codex".into(), codex.to_string_lossy().into_owned());
    let h2 = Hub::new(bins2, "");
    {
        let mut i = h2.mu.lock();
        i.settings.cloud.codex_env = "env_1".into();
        i.settings.cloud.codex_repos = vec!["https://github.com/acme/app".into()];
    }
    start_cloud(&h2, Meta { provider: "codex".into(), cwd: repo_dir.to_string_lossy().into_owned(), ..Default::default() }, "-v do the thing").unwrap();
    let got = std::fs::read_to_string(&codex_args).unwrap();
    let lines: Vec<&str> = got.trim().split('\n').collect();
    assert!(lines.len() >= 2 && lines[lines.len() - 2] == "--" && lines[lines.len() - 1] == "-v do the thing", "{lines:?}");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&repo_dir);
}

#[test]
fn a_snapshots_cloud_state_is_its_own_copy() {
    let h = Hub::new(BTreeMap::new(), "");
    let a = lifecycle::new_agent(
        &h,
        Meta {
            title: "up".into(),
            cwd: tmp_dir("snap").to_string_lossy().into_owned(),
            cloud: Some(CloudRef { kind: "codex".into(), id: "t1".into(), ..Default::default() }),
            ..Default::default()
        },
    );
    let s = a.snapshot();
    a.mu.lock().meta.cloud.as_mut().unwrap().status = "completed".into();
    assert_eq!(s.meta.cloud.unwrap().status, "");
}

#[test]
fn a_follow_up_reports_a_push_only_when_its_branch_moves_again() {
    let dir = tmp_dir("followup");
    let origin = dir.join("origin.git");
    let clone = dir.join("clone");
    git_run(&dir, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]);
    git_run(&dir, &["clone", "-q", origin.to_str().unwrap(), clone.to_str().unwrap()]);
    git_run(&clone, &["commit", "-q", "--allow-empty", "-m", "first round"]);
    git_run(&clone, &["push", "-q", "origin", "HEAD:refs/heads/claude/x"]);

    let h = Hub::new(BTreeMap::new(), "");
    let a = lifecycle::new_agent(
        &h,
        Meta {
            title: "up".into(),
            cwd: clone.to_string_lossy().into_owned(),
            cloud: Some(CloudRef {
                kind: "claude".into(),
                id: "s1".into(),
                want: "claude/x".into(),
                branch: "claude/x".into(),
                done: true,
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    cloud_followed_up(&h, &a, "and the tests too");
    check_cloud(&h, &a);
    assert_eq!(push_notes(&a), 0, "first round's branch was taken as the follow up's push");

    git_run(&clone, &["commit", "-q", "--allow-empty", "-m", "second round"]);
    git_run(&clone, &["push", "-q", "origin", "HEAD:refs/heads/claude/x"]);
    check_cloud(&h, &a);
    check_cloud(&h, &a);
    assert_eq!(push_notes(&a), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_codex_task_no_longer_listed_stops_counting_as_at_work() {
    let dir = tmp_dir("unlisted");
    let bin = dir.join("codex");
    std::fs::write(&bin, "#!/bin/sh\necho '{\"tasks\":[]}'\n").unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut bins = BTreeMap::new();
    bins.insert("codex".into(), bin.to_string_lossy().into_owned());
    let h = Hub::new(bins, "");
    h.mu.lock().settings.cloud.codex_env = "env1".into();

    let fresh = lifecycle::new_agent(
        &h,
        Meta {
            title: "fresh".into(),
            provider: "codex".into(),
            cwd: dir.to_string_lossy().into_owned(),
            cloud: Some(CloudRef { kind: "codex".into(), id: "t-new".into(), sent: GoTime::now(), ..Default::default() }),
            ..Default::default()
        },
    );
    let old = lifecycle::new_agent(
        &h,
        Meta {
            title: "old".into(),
            provider: "codex".into(),
            cwd: dir.to_string_lossy().into_owned(),
            cloud: Some(CloudRef {
                kind: "codex".into(),
                id: "t-old".into(),
                sent: GoTime::now().add(-chrono::Duration::hours(2)),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    check_cloud(&h, &fresh);
    check_cloud(&h, &old);
    assert!(!fresh.snapshot().meta.cloud.unwrap().done);
    assert!(old.snapshot().meta.cloud.unwrap().done);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_cloud_hand_off_with_an_unknown_account_is_refused() {
    let h = Hub::new(BTreeMap::new(), "");
    let err = resolve_cloud_account(&h, "wrok").unwrap_err();
    assert!(err.to_string().contains("no account named"), "{err}");
}

#[test]
fn a_follow_up_whose_branch_could_not_be_read_waits_for_a_baseline() {
    let dir = tmp_dir("baseline");
    let origin = dir.join("origin.git");
    let clone = dir.join("clone");
    git_run(&dir, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]);
    git_run(&dir, &["clone", "-q", origin.to_str().unwrap(), clone.to_str().unwrap()]);
    git_run(&clone, &["commit", "-q", "--allow-empty", "-m", "first round"]);
    git_run(&clone, &["push", "-q", "origin", "HEAD:refs/heads/claude/x"]);

    let h = Hub::new(BTreeMap::new(), "");
    let a = lifecycle::new_agent(
        &h,
        Meta {
            title: "up".into(),
            cwd: clone.to_string_lossy().into_owned(),
            cloud: Some(CloudRef {
                kind: "claude".into(),
                id: "s1".into(),
                want: "claude/x".into(),
                branch: "claude/x".into(),
                done: true,
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    git_run(&clone, &["remote", "set-url", "origin", dir.join("missing.git").to_str().unwrap()]);
    cloud_followed_up(&h, &a, "and the tests too");
    git_run(&clone, &["remote", "set-url", "origin", origin.to_str().unwrap()]);
    check_cloud(&h, &a);
    assert_eq!(push_notes(&a), 0);

    git_run(&clone, &["commit", "-q", "--allow-empty", "-m", "second round"]);
    git_run(&clone, &["push", "-q", "origin", "HEAD:refs/heads/claude/x"]);
    check_cloud(&h, &a);
    assert_eq!(push_notes(&a), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_cloud_approval_is_per_repo_not_per_folder() {
    let dir = tmp_dir("approval-repo");
    let wt_parent = tmp_dir("approval-wt");
    let wt = wt_parent.join("wt");
    git_run(&dir, &["init", "-q", "-b", "main"]);
    git_run(&dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
    git_run(&dir, &["worktree", "add", "-q", "-b", "side", wt.to_str().unwrap()]);
    let sub = dir.join("pkg").join("inner");
    std::fs::create_dir_all(&sub).unwrap();
    assert_eq!(
        cloud_approval_key_for_dir("codex", sub.to_str().unwrap()),
        cloud_approval_key_for_dir("codex", dir.to_str().unwrap())
    );
    assert_eq!(
        cloud_approval_key_for_dir("codex", wt.to_str().unwrap()),
        cloud_approval_key_for_dir("codex", dir.to_str().unwrap())
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&wt_parent);
}

#[test]
fn a_hand_off_from_a_repo_the_cloud_is_not_set_up_for_is_refused() {
    let dir = tmp_dir("wrong-repo");
    git_run(&dir, &["init", "-q", "-b", "main"]);
    git_run(&dir, &["remote", "add", "origin", "git@github.com:acme/other.git"]);
    let h = Hub::new(BTreeMap::new(), "");
    {
        let mut i = h.mu.lock();
        i.settings.cloud.codex_env = "env_1".into();
        i.settings.cloud.codex_repos = vec!["https://github.com/acme/app".into()];
    }
    let err = start_cloud(
        &h,
        Meta { title: "wrong repo".into(), cwd: dir.to_string_lossy().into_owned(), provider: "codex".into(), ..Default::default() },
        "do it",
    )
    .err()
    .unwrap();
    assert!(err.to_string().contains("acme/other"), "{err}");
    assert!(same_remote("git@github.com:acme/other.git", "https://x:tok@github.com/acme/other.git"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_cloud_hand_off_that_started_always_gets_its_tile() {
    // Subcase 1: a repo policy that refuses the mode
    {
        let bin_dir = tmp_dir("tile-policy-bin");
        let (bin, _) = fake_cloud_codex(&bin_dir, false);
        let dir = codex_repo("tile-policy-repo");
        std::fs::write(dir.join(".switchboard.json"), r#"{"allowedModes":["plan"]}"#).unwrap();
        let mut bins = BTreeMap::new();
        bins.insert("codex".into(), bin);
        let h = Hub::new(bins, "");
        {
            let mut i = h.mu.lock();
            i.settings.cloud.codex_env = "env_1".into();
            i.settings.cloud.codex_repos = vec!["https://github.com/acme/app".into()];
        }
        let a = start_cloud(
            &h,
            Meta { provider: "codex".into(), cwd: dir.to_string_lossy().into_owned(), mode: "default".into(), ..Default::default() },
            "do it",
        );
        assert!(a.is_ok(), "the task started but the hand off failed: {:?}", a.err());
        let _ = std::fs::remove_dir_all(&bin_dir);
        let _ = std::fs::remove_dir_all(&dir);
    }
    // Subcase 2: a task list that fails after the task is sent
    {
        let bin_dir = tmp_dir("tile-fail-bin");
        let (bin, tasks) = fake_cloud_codex(&bin_dir, true);
        let dir = codex_repo("tile-fail-repo");
        let mut bins = BTreeMap::new();
        bins.insert("codex".into(), bin);
        let h = Hub::new(bins, "");
        {
            let mut i = h.mu.lock();
            i.settings.cloud.codex_env = "env_1".into();
            i.settings.cloud.codex_repos = vec!["https://github.com/acme/app".into()];
        }
        let a = start_cloud(
            &h,
            Meta { provider: "codex".into(), cwd: dir.to_string_lossy().into_owned(), ..Default::default() },
            "do it",
        );
        assert!(!std::fs::read(&tasks).unwrap_or_default().is_empty(), "no task was sent");
        assert!(a.is_ok(), "the task started but the hand off failed: {:?}", a.err());
        let _ = std::fs::remove_dir_all(&bin_dir);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn claude_cloud_reads_the_new_session_from_its_terminal() {
    let dir = tmp_dir("pty-e2e");
    let args = dir.join("args");
    let fake = dir.join("claude");
    let script = format!(
        "#!/bin/sh\n[ -t 0 ] || {{ echo 'Error: --cloud requires an interactive terminal.'; exit 1; }}\nprintf '%s\\n' \"$@\" > {}\nprintf '\\033[1mCreated cloud session: Fix\\033[0m\\r\\nResume with: claude --teleport session_01Ab\\r\\nView: https://claude.ai/code/session_01Ab?from=cli&m=0\\r\\n'\ncat >/dev/null\n",
        args.display()
    );
    std::fs::write(&fake, script).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let id = claude_cloud(
        fake.to_str().unwrap(),
        dir.to_str().unwrap(),
        &[],
        "main",
        "fix the bug\n\nPush your work to the branch claude/x.",
        Duration::from_secs(60),
    )
    .unwrap();
    assert_eq!(id, "session_01Ab");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// cloud_claude_test.go ports

#[test]
fn the_cloud_reader_parses_what_claude_answers() {
    let r = parse_cloud_answer(br#"{"type":"control_response","response":{"subtype":"success","request_id":"r1","response":{"status":"ok","title":"Graph readers","waiting_connectors":[{"tool_use_id":"toolu_2","tool_name":"mcp__claude-code-remote__add_repo","id":"c1"}],"session":{"id":"session_1","status":"requires_action","last_event_at":"2026-12-03T04:48:42Z","summary":{"needs_action":"Approve attaching the repo"}}}}}"#).unwrap();
    let s = r.session.as_ref().unwrap();
    assert_eq!(s.status, "requires_action");
    assert_eq!(s.last_event_at, "2026-12-03T04:48:42Z");
    assert_eq!(s.summary.needs_action, "Approve attaching the repo");
    assert_eq!(r.waiting.len(), 1);
    assert_eq!(r.waiting[0].tool_use_id, "toolu_2");
}

#[test]
fn a_cloud_sessions_transcript_and_state_reach_its_tile_and_the_dispatcher() {
    let h = Hub::new(BTreeMap::new(), "");
    h.dispatcher.mu.lock().state = State::Working;
    let a = lifecycle::new_agent(
        &h,
        Meta {
            title: "graph readers".into(),
            cwd: tmp_dir("tile-disp").to_string_lossy().into_owned(),
            parent: "dispatcher".into(),
            cloud: Some(CloudRef {
                kind: "claude".into(),
                id: "session_1".into(),
                url: "https://claude.ai/code/session_1".into(),
                status: "pending".into(),
                ..Default::default()
            }),
            ..Default::default()
        },
    );
    a.mu.lock().add_entry(Entry { kind: EntryKind::User, text: "make the walk faster".into(), ..Default::default() });

    let mut transcript = vec![
        cloud_entry("u1", "user", json!("make the walk faster\n\nPush your work to the branch claude/x.")),
        cloud_entry("u2", "assistant", json!([{"type": "text", "text": "Looking at the repo first."}])),
        cloud_entry("u3", "assistant", json!([{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "git status"}}])),
        cloud_entry("u4", "user", json!([{"type": "tool_result", "tool_use_id": "t1", "content": "On branch master"}])),
    ];
    let read = |status: &str, entries: Option<Vec<Value>>, waiting: Vec<CloudPrompt>| {
        let s = CloudSession {
            status: status.into(),
            last_event_at: status.into(),
            summary: CloudSummary { status_detail: "The container ran out of disk.".into(), ..Default::default() },
        };
        let fresh = entries.is_some();
        apply_cloud_read(&h, &a, CloudRead { session: Some(s), waiting, entries: entries.unwrap_or_default(), fresh, err: None });
    };
    let count = |kind: EntryKind, text: &str| {
        a.snapshot().entries.iter().filter(|e| e.kind == kind && e.text.contains(text)).count()
    };

    read("running", Some(transcript.clone()), vec![]);
    let s = a.snapshot();
    assert_eq!(s.state, State::Working);
    assert_eq!(count(EntryKind::Assistant, "Looking at the repo"), 1);
    assert_eq!(count(EntryKind::User, "make the walk faster"), 1);
    assert_eq!(count(EntryKind::Tool, "git status"), 1);
    let line = cloud_status_line(&s);
    assert!(!line.contains("Done") && !line.contains("Finished"), "{line}");

    transcript.push(cloud_entry(
        "u5",
        "assistant",
        json!([{"type": "tool_use", "id": "t2", "name": "mcp__claude-code-remote__add_repo",
            "input": {"owner": "YeshID-inc", "repo": "yeshid-app", "access": "push"}}]),
    ));
    read(
        "requires_action",
        Some(transcript.clone()),
        vec![CloudPrompt { tool_use_id: "t2".into(), tool_name: "mcp__claude-code-remote__add_repo".into() }],
    );
    let s = a.snapshot();
    assert_eq!(s.state, State::NeedsYou);
    assert_eq!(s.pending.len(), 1);
    assert_eq!(s.pending[0].tool, "mcp__claude-code-remote__add_repo");
    assert!(s.pending[0].summary.contains("yeshid-app"));
    assert_eq!(count(EntryKind::Assistant, "Looking at the repo"), 1);
    assert_eq!(count(EntryKind::Tool, "git status"), 1);
    let line = cloud_status_line(&s);
    assert!(line.contains("add_repo") && line.contains("claude.ai"), "{line}");
    // Switchboard must refuse to answer a cloud prompt directly.
    assert!(!lifecycle::answer(&a, &s.pending[0].req_id, true, false, &BTreeMap::new()));
    assert_eq!(a.snapshot().state, State::NeedsYou);

    read("requires_action", None, vec![]);
    {
        let reports = h.mu.lock().reports.clone();
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert!(reports[0].contains("graph readers") && reports[0].contains("needs the user"));
    }

    cloud_followed_up(&h, &a, "go on");
    transcript.extend([
        cloud_entry("u6", "user", json!("go on")),
        cloud_entry("u7", "user", json!([{"type": "tool_result", "tool_use_id": "t2", "content": "attached", "is_error": false}])),
        cloud_entry("u8", "assistant", json!([{"type": "text", "text": "Pushed the fix."}])),
    ]);
    read("running", Some(transcript), vec![]);
    let s = a.snapshot();
    assert_eq!(s.state, State::Working);
    assert!(s.pending.is_empty());
    assert_eq!(count(EntryKind::User, "go on"), 1);

    read("idle", None, vec![]);
    let s = a.snapshot();
    assert_eq!(s.state, State::Done);
    assert!(s.meta.cloud.as_ref().unwrap().done);
    assert_eq!(count(EntryKind::Assistant, "Pushed the fix."), 1);
    assert!(cloud_status_line(&s).contains("Pushed the fix."));
    {
        let reports = h.mu.lock().reports.clone();
        assert_eq!(reports.len(), 2, "{reports:?}");
        assert!(reports[1].contains("finished its turn in Claude Code on the web"));
    }
    read("idle", None, vec![]);
    assert_eq!(h.mu.lock().reports.len(), 2);

    read("failed", None, vec![]);
    let s = a.snapshot();
    assert_eq!(s.state, State::Failed);
    assert_eq!(s.err, "The container ran out of disk.");
    {
        let reports = h.mu.lock().reports.clone();
        assert_eq!(reports.len(), 3, "{reports:?}");
        assert!(reports[2].contains("failed in Claude Code on the web"));
    }

    apply_cloud_read(&h, &a, CloudRead { err: Some("context deadline exceeded".into()), ..Default::default() });
    assert!(cloud_status_line(&a.snapshot()).contains("Cannot read the cloud session"));
}

#[test]
fn a_cloud_prompt_with_no_tool_in_the_transcript_still_needs_the_user() {
    let h = Hub::new(BTreeMap::new(), "");
    let a = lifecycle::new_agent(
        &h,
        Meta {
            title: "up".into(),
            cwd: tmp_dir("no-tool").to_string_lossy().into_owned(),
            cloud: Some(CloudRef { kind: "claude".into(), id: "session_1".into(), status: "running".into(), ..Default::default() }),
            ..Default::default()
        },
    );
    let s = CloudSession {
        status: "requires_action".into(),
        summary: CloudSummary { needs_action: "Approve the network request".into(), ..Default::default() },
        ..Default::default()
    };
    apply_cloud_read(&h, &a, CloudRead { session: Some(s), ..Default::default() });
    let snap = a.snapshot();
    assert_eq!(snap.state, State::NeedsYou);
    assert_eq!(cloud_status_line(&snap), "Needs you on claude.ai: Approve the network request");
}

#[test]
fn a_refused_ref_says_why_without_the_clis_own_advice() {
    let out = "\x1b[2K Error: --ref main can't be used: the GitHub App is not set up for this repository, so the session would be seeded\r\nfrom your local working tree instead. Set up the GitHub integration at https://claude.ai/code, or drop --ref to seed from local HEAD.\r\n";
    let why = ref_refusal(&strip_terminal(out));
    assert_eq!(
        why.as_deref(),
        Some("the GitHub App is not set up for this repository, so the session would be seeded from your local working tree instead. Set up the GitHub integration at https://claude.ai/code.")
    );
    assert!(ref_refusal("Created cloud session: Fix").is_none());
}

#[test]
fn the_cloud_starts_from_the_pushed_branch_or_the_default_branch() {
    let dir = tmp_dir("startref");
    let origin = dir.join("origin.git");
    let clone = dir.join("clone");
    git_run(&dir, &["init", "-q", "--bare", "-b", "trunk", origin.to_str().unwrap()]);
    git_run(&dir, &["clone", "-q", origin.to_str().unwrap(), clone.to_str().unwrap()]);
    git_run(&clone, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git_run(&clone, &["push", "-q", "origin", "trunk"]);
    git_run(&clone, &["checkout", "-qb", "side"]);
    assert_eq!(cloud_start_ref(clone.to_str().unwrap()).unwrap(), "trunk");
    git_run(&clone, &["push", "-q", "origin", "side"]);
    assert_eq!(cloud_start_ref(clone.to_str().unwrap()).unwrap(), "side");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = cloud::DEFAULT_CLOUD_CAP;
}
