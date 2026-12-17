use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use sb_repo::adopt::*;
use sb_repo::archive::*;
use sb_repo::changes::*;
use sb_repo::cleanup::*;
use sb_repo::diff::FileDiff;
use sb_repo::finish::*;
use sb_repo::overlap::*;
use sb_repo::policy::*;
use sb_repo::transport::{for_host, worktree_home_for_host};
use sb_repo::work_since::*;
use sb_repo::*;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

fn test_repo() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    let d = Direct::default();
    let dir = t.path().to_str().unwrap();
    let env = [
        "GIT_AUTHOR_NAME=Arthur Dent",
        "GIT_AUTHOR_EMAIL=arthur@example.example",
        "GIT_COMMITTER_NAME=Arthur Dent",
        "GIT_COMMITTER_EMAIL=arthur@example.example",
    ]
    .map(String::from);
    d.git_env(dir, &env, &["init", "-q", "-b", "main"], true)
        .unwrap();
    fs::create_dir_all(t.path().join("magrathea")).unwrap();
    fs::write(t.path().join("magrathea/a.txt"), "one").unwrap();
    fs::write(t.path().join(".gitignore"), "*.log\n").unwrap();
    d.git_env(dir, &env, &["add", "-A"], true).unwrap();
    d.git_env(dir, &env, &["commit", "-q", "-m", "Don't Panic"], true)
        .unwrap();
    t
}

fn commit_all(dir: &str, files: &[&str]) {
    let d = Direct::default();
    let env = [
        "GIT_AUTHOR_NAME=Arthur Dent",
        "GIT_AUTHOR_EMAIL=arthur@example.example",
        "GIT_COMMITTER_NAME=Arthur Dent",
        "GIT_COMMITTER_EMAIL=arthur@example.example",
    ]
    .map(String::from);
    let mut add = vec!["add"];
    add.extend_from_slice(files);
    d.git_env(dir, &env, &add, true).unwrap();
    d.git_env(dir, &env, &["commit", "-q", "-m", "Mostly harmless"], true)
        .unwrap();
}

// ---- git_test.go ----

#[test]
fn a_worktree_keeps_the_subfolder_and_is_removed_with_its_branch() {
    let t = test_repo();
    let home = tempfile::tempdir().unwrap();
    let d = Direct::default();
    let dir = t.path().to_str().unwrap();
    let sub = t.path().join("magrathea");
    let added = d
        .add_worktree(
            sub.to_str().unwrap(),
            home.path().to_str().unwrap(),
            "find-the-question",
            "",
        )
        .unwrap();
    assert_eq!(Path::new(&added.path).file_name().unwrap(), "magrathea");
    assert_eq!(
        fs::read_to_string(Path::new(&added.path).join("a.txt")).unwrap(),
        "one"
    );
    assert_eq!(d.root(&added.path), d.root(dir));

    let wt_top = Path::new(&added.path)
        .parent()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let w = Worktree {
        cwd: added.path.clone(),
        repo: d.root(dir),
        worktree: wt_top.clone(),
        branch: added.branch.clone(),
        ignored: vec![],
    };
    assert_eq!(d.leftovers(&w).unwrap(), "");
    fs::write(Path::new(&added.path).join("a.txt"), "changed").unwrap();
    commit_all(&added.path, &["a.txt"]);
    fs::write(Path::new(&added.path).join("b.txt"), "draft").unwrap();
    let left = d.leftovers(&w).unwrap();
    assert!(
        left.contains("1 uncommitted") && left.contains("1 commit not merged"),
        "leftovers: {left:?}"
    );
    d.remove_worktree(&w).unwrap();
    assert!(!Path::new(&wt_top).exists());
    assert_eq!(d.git(dir, &["branch", "--list", &added.branch]).unwrap(), "");
}

#[test]
fn ignored_files_in_a_worktree_are_leftovers_and_are_named() {
    let t = test_repo();
    let home = tempfile::tempdir().unwrap();
    let d = Direct::default();
    let dir = t.path().to_str().unwrap();
    fs::write(t.path().join(".git/info/exclude"), ".env\nbabel-fish/\n").unwrap();
    let added = d
        .add_worktree(dir, home.path().to_str().unwrap(), "deep-thought", "")
        .unwrap();
    let w = Worktree {
        cwd: added.path.clone(),
        repo: d.root(dir),
        worktree: added.path.clone(),
        branch: added.branch,
        ignored: vec![],
    };
    fs::write(Path::new(&added.path).join(".env"), "ANSWER=42").unwrap();
    fs::create_dir_all(Path::new(&added.path).join("babel-fish")).unwrap();
    fs::write(
        Path::new(&added.path).join("babel-fish/ear.txt"),
        "translate",
    )
    .unwrap();
    let left = d.leftovers(&w).unwrap();
    for want in ["2 git-ignored files", ".env", "babel-fish/"] {
        assert!(left.contains(want), "leftovers {left:?} missing {want:?}");
    }
    assert!(!left.contains("uncommitted"));
}

#[test]
#[ignore = "requires Hub + fakeagent (sb-core/sb-fakeagent)"]
fn setup_gate() {}

// ---- worktree_rule_test.go ----

#[test]
fn worktree_rule() {
    let d = Direct::default();
    for (global, repo_rule, busy, want) in [
        ("", "", false, false),
        ("", "", true, true),
        ("always", "", false, true),
        ("never", "", true, false),
        ("always", "never", true, false),
        ("never", "always", false, true),
        ("never", "whenBusy", true, true),
        ("always", "whenBusy", false, false),
    ] {
        let t = test_repo();
        let dir = t.path().to_str().unwrap();
        if !repo_rule.is_empty() {
            fs::write(
                t.path().join(".switchboard.json"),
                format!(r#"{{"worktree": {{"use": "{repo_rule}"}}}}"#),
            )
            .unwrap();
        }
        let got = d.wants_worktree_in(dir, global, busy).unwrap();
        assert_eq!(got, want, "case ({global:?}, {repo_rule:?}, {busy})");
    }
}

#[test]
fn worktree_outside_repo() {
    let t = tempfile::tempdir().unwrap();
    let d = Direct::default();
    assert!(!d
        .wants_worktree_in(t.path().to_str().unwrap(), "always", true)
        .unwrap());
}

#[test]
fn worktree_bad_rule() {
    let t = test_repo();
    let d = Direct::default();
    let dir = t.path().to_str().unwrap();
    fs::write(
        t.path().join(".switchboard.json"),
        r#"{"worktree": {"use": "sometimes"}}"#,
    )
    .unwrap();
    assert!(d.wants_worktree_in(dir, "", false).is_err());
}

#[test]
fn worktree_arg_wins() {
    let d = Direct::default();
    for want in [true, false] {
        let t = test_repo();
        let dir = t.path().to_str().unwrap();
        let opp = if want { "never" } else { "always" };
        fs::write(
            t.path().join(".switchboard.json"),
            format!(r#"{{"maxSessions": 1, "worktree": {{"use": "{opp}"}}}}"#),
        )
        .unwrap();
        let policy_default = d.wants_worktree_in(dir, opp, true).unwrap();
        assert_eq!(policy_default, !want);
        assert_eq!(resolve_worktree_choice(Some(want), policy_default), want);
    }
    let note = worktree_note(
        "whenBusy",
        &[
            ("".into(), "/repo/a".into(), "always".into()),
            ("box".into(), "/srv/b".into(), "never".into()),
            ("box".into(), "/srv/b".into(), "never".into()),
        ],
    );
    assert_eq!(
        note,
        "New sessions use a worktree: when another session is in the repo; always in /repo/a; never in /srv/b on box."
    );
}

// ---- work_test.go ----

#[test]
fn user_turn() {
    for (from, want) in [
        ("", true),
        ("dispatcher", false),
        ("switchboard", false),
        ("script:deep-thought", false),
    ] {
        assert_eq!(sb_repo::user_turn(turn_source([from])), want, "from={from:?}");
    }
    assert!(!sb_repo::user_turn(turn_source(["arthur", "dispatcher"])));
    assert_eq!(
        turn_by_report("user and dispatcher"),
        " after messages from you and the user"
    );
    assert_eq!(turn_by_name("script"), "the user's script");
}

// ---- work_since_test.go ----

#[test]
fn window_work() {
    let from = Utc.with_ymd_and_hms(2026, 12, 4, 0, 0, 0).unwrap();
    let to = from + ChronoDuration::days(1);
    let at = |h: i64| from + ChronoDuration::hours(h);
    let ask = vec![WindowQuestion {
        question: "Bring a towel?".into(),
    }];
    let mut s = WindowSnapshot {
        state: "Done".into(),
        busy: false,
        title: "Heart of Gold".into(),
        host: String::new(),
        cwd: "/repo".into(),
        repo: "/repo".into(),
        branch: String::new(),
        work_branch: String::new(),
        goal: String::new(),
        created: Some(at(-30)),
        entries: vec![
            WindowEntry {
                kind: WindowEntryKind::Assistant,
                text: "old reply".into(),
                detail: String::new(),
                questions: vec![],
                at: Some(at(-20)),
            },
            WindowEntry {
                kind: WindowEntryKind::Tool,
                text: String::new(),
                detail: "Always".into(),
                questions: ask.clone(),
                at: Some(at(-19)),
            },
            WindowEntry {
                kind: WindowEntryKind::User,
                text: "improbability drive".into(),
                detail: String::new(),
                questions: vec![],
                at: Some(at(9)),
            },
            WindowEntry {
                kind: WindowEntryKind::Tool,
                text: String::new(),
                detail: "Yes".into(),
                questions: ask,
                at: Some(at(10)),
            },
            WindowEntry {
                kind: WindowEntryKind::Assistant,
                text: "42".into(),
                detail: String::new(),
                questions: vec![],
                at: Some(at(11)),
            },
        ],
    };
    let (ws, qs) = sb_repo::work_since::window_work(&s, &from, &to, |_, p| p.into()).unwrap();
    assert_eq!(ws.reply, "42");
    assert_eq!(ws.tags, vec!["finished"]);
    assert_eq!(qs.len(), 1);
    assert_eq!(qs[0].answer, "Yes");

    s.entries.push(WindowEntry {
        kind: WindowEntryKind::Assistant,
        text: "so long".into(),
        detail: String::new(),
        questions: vec![],
        at: Some(at(30)),
    });
    let (ws, _) = sb_repo::work_since::window_work(&s, &from, &to, |_, p| p.into()).unwrap();
    assert_eq!(ws.reply, "42");
    assert_eq!(ws.tags, vec!["worked in"]);
    assert_eq!(ws.state, "");

    s.entries = vec![WindowEntry {
        kind: WindowEntryKind::Assistant,
        text: "undated".into(),
        detail: String::new(),
        questions: vec![],
        at: None,
    }];
    assert!(sb_repo::work_since::window_work(&s, &from, &to, |_, p| p.into()).is_none());

    s.created = Some(at(2));
    let (ws, _) = sb_repo::work_since::window_work(&s, &from, &to, |_, p| p.into()).unwrap();
    assert_eq!(ws.reply, "undated");
    assert!(ws.tags.contains(&"started".to_owned()));

    assert_eq!(chosen(r#""Which?"="A", "Next?"="B""#), "A; B");
    assert_eq!(chosen("plain answer"), "plain answer");
}

// ---- finish_test.go ----

const PROSE_REPLY: &str = "Don't commit the whole working tree. It holds 166 files:\n\n- **`apps.templ`:** a `style=\"flex-wrap: nowrap;\"` edit.\n- **165 `_templ.go` files:** regenerated.\n\nStage these:\n\n- `backend/magrathea/cmd/devapp`\n\n<<<commit>>>\nRuns the local app under devapp\n\ndev.sh starts devapp on the app's port.\n<<<title>>>\nRuns the local app with Claude Code in a panel\n<<<body>>>\nNo ticket.\n\n- **The panel:** toggled with Ctrl+`. It runs `claude` in a pty.\n\n```sh\nbash dev.sh\n```\n<<<end>>>";

#[test]
fn parse_prose() {
    let d = parse_draft(PROSE_REPLY, &["commit", "title", "body"]).unwrap();
    assert_eq!(
        d.commit,
        "Runs the local app under devapp\n\ndev.sh starts devapp on the app's port."
    );
    assert_eq!(d.title, "Runs the local app with Claude Code in a panel");
    assert_eq!(
        d.body,
        "No ticket.\n\n- **The panel:** toggled with Ctrl+`. It runs `claude` in a pty.\n\n```sh\nbash dev.sh\n```"
    );
}

#[test]
fn draft_reply() {
    let (cut, _) = PROSE_REPLY.split_once("\n- **The panel").unwrap();
    let es = vec![
        DraftEntry {
            kind: DraftEntryKind::User,
            text: "earlier".into(),
        },
        DraftEntry {
            kind: DraftEntryKind::User,
            text: "ask".into(),
        },
        DraftEntry {
            kind: DraftEntryKind::Assistant,
            text: cut.into(),
        },
    ];
    let mut with_err = es.clone();
    with_err.push(DraftEntry {
        kind: DraftEntryKind::Error,
        text: "error_during_execution".into(),
    });
    assert!(sb_repo::finish::draft_reply(DraftSessionState::Done, "", &with_err, 1).is_err());
    assert!(sb_repo::finish::draft_reply(DraftSessionState::Interrupted, "", &es, 1).is_err());
    let reply = sb_repo::finish::draft_reply(DraftSessionState::Done, "", &es, 1).unwrap();
    assert!(parse_draft(&reply, &["commit", "title", "body"]).is_err());
}

#[test]
fn finish_tile() {
    let cases = [
        (
            FinishStatus {
                cli: "gh".into(),
                busy: true,
                ..Default::default()
            },
            "Preparing the pull request",
            "",
        ),
        (
            FinishStatus {
                cli: "gh".into(),
                err: "The session stopped".into(),
                ..Default::default()
            },
            "Pull request failed: The session stopped",
            "$stFail",
        ),
        (
            FinishStatus {
                cli: "gh".into(),
                draft: Some(PrDraft::default()),
                ..Default::default()
            },
            "Pull request is ready to review",
            "$stReady",
        ),
    ];
    for (f, want, color) in cases {
        let (text, got_color) = finish_status_line(&f).unwrap();
        assert!(text.starts_with(want), "got {text:?}, want prefix {want:?}");
        if !color.is_empty() {
            assert_eq!(got_color, color);
        }
    }
}

#[test]
fn draft_prompt_and_local_finish_flow() {
    let p = draft_prompt("gh", "switchboard/fix", "origin/main", FinishStep::Commit);
    assert!(p.contains("<<<commit>>>") && p.contains("<<<title>>>") && p.contains("<<<body>>>"));
    assert!(p.contains("gh pr list --state merged"));
    let p_glab = draft_prompt("glab", "switchboard/fix", "origin/main", FinishStep::Open);
    assert!(p_glab.contains("glab mr list --merged"));

    let t = test_repo();
    let home = tempfile::tempdir().unwrap();
    let d = Direct::default();
    let dir = t.path().to_str().unwrap();
    let added = d
        .add_worktree(dir, home.path().to_str().unwrap(), "finish-me", "")
        .unwrap();
    let w = Worktree {
        cwd: added.path.clone(),
        repo: d.root(dir),
        worktree: added.path.clone(),
        branch: added.branch.clone(),
        ignored: vec![],
    };
    assert_eq!(d.finish_cli(true, &w, false, |_| true), "local");
    fs::write(Path::new(&added.path).join("note.txt"), "hello\n").unwrap();
    let st = d
        .read_branch(&w.repo, "repo", &w.worktree, &w.branch, "local")
        .unwrap();
    assert_eq!(st.dirty, vec!["note.txt"]);
    assert_eq!(st.ahead, 0);
    // Ensure author config is set for commit_work and merge_local.
    d.git(&w.repo, &["config", "user.email", "arthur@example.example"])
        .unwrap();
    d.git(&w.repo, &["config", "user.name", "Arthur Dent"])
        .unwrap();
    d.commit_work(&w.worktree, &w.branch, "Add note", "fallback")
        .unwrap();
    let st = d
        .read_branch(&w.repo, "repo", &w.worktree, &w.branch, "local")
        .unwrap();
    assert!(st.dirty.is_empty());
    assert_eq!(st.ahead, 1);
    d.merge_local(&w, "repo", "Squash add note", "fallback")
        .unwrap();
    assert_eq!(fs::read_to_string(t.path().join("note.txt")).unwrap(), "hello\n");
}

// ---- overlap_test.go ----

#[test]
fn two_running_sessions_touching_one_file_are_badged_with_the_file_and_each_other() {
    let repo = "/tmp/overlap-repo";
    let ford = LiveSession {
        id: "1".into(),
        title: "Ford".into(),
        cwd: repo.into(),
        repo: repo.into(),
        touched: ["guide/earth.md".into(), "towel.txt".into()].into(),
        ..Default::default()
    };
    let arthur = LiveSession {
        id: "2".into(),
        title: "Arthur".into(),
        cwd: "/tmp/wt".into(),
        repo: repo.into(),
        worktree: "/tmp/wt".into(),
        touched: ["guide/earth.md".into()].into(),
        ..Default::default()
    };
    let elsewhere = LiveSession {
        id: "3".into(),
        title: "Marvin".into(),
        cwd: "/tmp/other".into(),
        repo: "/tmp/other".into(),
        touched: ["guide/earth.md".into()].into(),
        ..Default::default()
    };
    let ended = LiveSession {
        id: "4".into(),
        title: "Agrajag".into(),
        cwd: repo.into(),
        repo: repo.into(),
        ended: true,
        touched: ["towel.txt".into()].into(),
        ..Default::default()
    };
    let all = vec![ford.clone(), arthur, elsewhere.clone(), ended];
    let got = overlaps(&ford, &all);
    assert_eq!(
        got,
        vec![Overlap {
            path: "guide/earth.md".into(),
            with: "Arthur".into()
        }]
    );
    assert!(overlaps(&elsewhere, &all).is_empty());
    assert_eq!(overlap_tip(&got), "Also edited by Arthur: guide/earth.md");
}

#[test]
fn the_dispatcher_gets_the_checkout_in_a_busy_repo_only_when_it_asks_for_it() {
    let t = test_repo();
    let d = Direct::default();
    let dir = t.path().to_str().unwrap();
    let default_busy = d.wants_worktree_in(dir, "", true).unwrap();
    assert!(default_busy);
    assert!(!resolve_worktree_choice(Some(false), default_busy));
    assert!(resolve_worktree_choice(None, default_busy));
}

#[test]
fn merge_tree_finds_a_worktree_branch_that_conflicts_with_its_base() {
    let t = test_repo();
    let home = tempfile::tempdir().unwrap();
    let d = Direct::default();
    let dir = t.path().to_str().unwrap();
    let added = d
        .add_worktree(dir, home.path().to_str().unwrap(), "improbability", "")
        .unwrap();
    let w = Worktree {
        cwd: added.path.clone(),
        repo: d.root(dir),
        worktree: added.path.clone(),
        branch: added.branch.clone(),
        ignored: vec![],
    };
    assert!(d.conflicts(&w).unwrap().is_empty());
    fs::write(Path::new(&added.path).join("magrathea/a.txt"), "infinite").unwrap();
    commit_all(&added.path, &["magrathea/a.txt"]);
    fs::write(t.path().join("magrathea/a.txt"), "finite").unwrap();
    commit_all(dir, &["magrathea/a.txt"]);

    let got = d.conflicts(&w).unwrap();
    assert_eq!(got, vec!["magrathea/a.txt"]);
    let work_out = d.work(&WorkIn {
        cwd: w.cwd.clone(),
        repo: w.repo.clone(),
        worktree: w.worktree.clone(),
        work_branch: w.branch.clone(),
        ..Default::default()
    });
    assert_eq!(work_out.conflicts, vec!["magrathea/a.txt"]);
    let flags = session_flags(&[], &w.branch, &w.repo, &got, None, None, vec![]);
    assert_eq!(flags.len(), 1);
    assert!(flags[0].tip.contains("conflict") && flags[0].tip.contains("magrathea/a.txt"));
}

// ---- adopt_test.go ----

#[test]
fn a_cut_log_settles_questions_from_before_the_gap_and_keeps_later_ones_open() {
    let lines = vec![
        LogLine {
            seq: 1,
            input: true,
            data: br#"{"type":"user","message":{"role":"user","content":"go"}}"#.to_vec(),
        },
        LogLine {
            seq: 2,
            input: false,
            data: br#"{"type":"control_request","request_id":"before","request":{"subtype":"can_use_tool"}}"#.to_vec(),
        },
        LogLine {
            seq: 3,
            input: true,
            data: br#"{"id":4,"method":"x"}"#.to_vec(),
        },
        LogLine {
            seq: 9,
            input: false,
            data: br#"{"type":"control_request","request_id":"after","request":{"subtype":"can_use_tool"}}"#.to_vec(),
        },
    ];
    let (answered, next) = adopt_answers(&lines);
    assert!(answered.get("before").copied().unwrap_or(false));
    assert!(!answered.get("after").copied().unwrap_or(false));
    assert_eq!(next, 4 + 5);
    assert!(open_turn(ProviderKind::Claude, &lines));
    let mut ended = lines.clone();
    ended.push(LogLine {
        seq: 10,
        input: false,
        data: br#"{"type":"result"}"#.to_vec(),
    });
    assert!(!open_turn(ProviderKind::Claude, &ended));
}

#[test]
fn an_adopted_codex_session_gets_its_earlier_turns_from_the_log() {
    let lines = vec![
        LogLine {
            seq: 1,
            input: true,
            data: br#"{"id":1,"method":"initialize","params":{}}"#.to_vec(),
        },
        LogLine {
            seq: 2,
            input: false,
            data: br#"{"id":1,"result":{}}"#.to_vec(),
        },
        LogLine {
            seq: 3,
            input: true,
            data: br#"{"id":2,"method":"thread/resume","params":{"threadId":"th1"}}"#.to_vec(),
        },
        LogLine {
            seq: 4,
            input: false,
            data: br#"{"id":2,"result":{"thread":{"id":"th1","turns":[{"items":[{"type":"userMessage","id":"u1","content":[{"type":"text","text":"earlier question"}]},{"type":"agentMessage","id":"m1","text":"earlier answer"}]}]}}}"#.to_vec(),
        },
    ];
    let items = codex_thread_items(&lines);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["type"], "userMessage");
    assert_eq!(items[1]["text"], "earlier answer");
}

#[test]
fn an_adopted_gemini_session_rebuilds_its_history_and_ends_its_turn() {
    let lines = vec![
        LogLine {
            seq: 1,
            input: true,
            data: br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#.to_vec(),
        },
        LogLine {
            seq: 2,
            input: false,
            data: br#"{"jsonrpc":"2.0","id":1,"result":{}}"#.to_vec(),
        },
        LogLine {
            seq: 3,
            input: true,
            data: br#"{"jsonrpc":"2.0","id":2,"method":"session/load","params":{"sessionId":"s1"}}"#.to_vec(),
        },
        LogLine {
            seq: 4,
            input: false,
            data: br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"earlier question"}}}}"#.to_vec(),
        },
        LogLine {
            seq: 5,
            input: false,
            data: br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"earlier answer"}}}}"#.to_vec(),
        },
        LogLine {
            seq: 6,
            input: false,
            data: br#"{"jsonrpc":"2.0","id":2,"result":{}}"#.to_vec(),
        },
        LogLine {
            seq: 7,
            input: true,
            data: br#"{"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{"sessionId":"s1"}}"#.to_vec(),
        },
        LogLine {
            seq: 8,
            input: false,
            data: br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"new answer"}}}}"#.to_vec(),
        },
    ];
    assert!(open_turn(ProviderKind::Gemini, &lines));
    let (prompts, load) = gemini_log_prompts(&lines);
    assert!(prompts.contains("3"));
    assert_eq!(load.as_deref(), Some("2"));

    let mut finished = lines.clone();
    finished.push(LogLine {
        seq: 9,
        input: false,
        data: br#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#.to_vec(),
    });
    assert!(!open_turn(ProviderKind::Gemini, &finished));
}

#[test]
fn the_changes_view_keeps_its_last_result_while_the_host_is_away() {
    let mut cache = ChangeCache::default();
    cache.set(
        "far",
        Changes {
            on: "gone-host".into(),
            files: vec![FileDiff {
                path: "a.go".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        false,
    );
    let c = cache.stale_if_offline("far").unwrap();
    assert!(c.stale && c.files.len() == 1);
}

#[test]
fn replies_made_during_a_replay_are_sent_only_for_requests_nobody_answered() {
    let mut deferred = vec![
        serde_json::to_vec(
            &json!({"type":"control_response","response":{"request_id":"r1","subtype":"success"}}),
        )
        .unwrap(),
        serde_json::to_vec(
            &json!({"type":"control_response","response":{"request_id":"r2","subtype":"error"}}),
        )
        .unwrap(),
        serde_json::to_vec(&json!({"id":5,"error":{"code":-32601}})).unwrap(),
        serde_json::to_vec(&json!({"id":6,"method":"model/list"})).unwrap(),
    ];
    let answered = BTreeMap::from([("r1".into(), true)]);
    let got = unanswered_replies(&mut deferred, &answered);
    assert_eq!(got.len(), 2);
    assert!(String::from_utf8_lossy(&got[0]).contains("\"r2\""));
    assert!(String::from_utf8_lossy(&got[1]).contains("\"id\":5"));
    assert!(unanswered_replies(&mut deferred, &BTreeMap::new()).is_empty());
}

#[test]
fn an_adopted_session_keeps_the_text_of_long_messages_and_messages_with_images() {
    let with_image = serde_json::to_vec(&json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": [
                {"type": "text", "text": "look at this"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": ""}}
            ]
        }
    }))
    .unwrap();
    let msg = sent_entry(ProviderKind::Claude, &with_image).unwrap();
    assert_eq!(msg.text, "look at this");
    assert!(msg.had_image);

    let long = "all work and no play ".repeat(4000);
    let long_line = serde_json::to_vec(&json!({
        "type": "user",
        "message": {"role": "user", "content": long}
    }))
    .unwrap();
    let msg = sent_entry(ProviderKind::Claude, &long_line).unwrap();
    assert_eq!(msg.text, long);
}

// ---- archive.rs & cleanup.rs & allow_project.rs & repo.Files & HostRunner ----

#[test]
fn archive_helpers_newest_where_leftovers_and_labels() {
    let t1 = Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0).unwrap();
    let t2 = Utc.with_ymd_and_hms(2026, 12, 2, 10, 0, 0).unwrap();
    let sorted = newest_archived(vec![("a", t1), ("b", t2), ("c", t1)], |x| x.1);
    assert_eq!(sorted.iter().map(|x| x.0).collect::<Vec<_>>(), vec!["b", "a", "c"]);

    assert_eq!(
        arch_where("", "/srv/app", "box", "main", "wt", "Tea", |_, p| p.into()),
        "Tea  ·  box: /srv/app  ·  main"
    );
    assert_eq!(arch_left_status(Ok("")), (ARCHIVE_MERGED_LABEL.into(), "$inkFaint"));
    assert_eq!(
        arch_left_status(Ok("1 uncommitted change")),
        ("Worktree has 1 uncommitted change".into(), "$stNeed")
    );
    assert_eq!(
        arch_left_status(Err("offline")),
        (ARCHIVE_UNCHECKED_LABEL.into(), "$stNeed")
    );
    assert_eq!(archived_count_label(0), "");
    assert_eq!(archived_count_label(1), "1 archived session");
    assert_eq!(archived_count_label(3), "3 archived sessions");
    assert!(can_archive_immediately(true, false, false));
    assert!(!can_archive_immediately(true, true, false));
    assert_eq!(
        archive_goal_report("Tea"),
        "Tea: the user archived the goal and its sessions."
    );
}

#[test]
fn cleanup_helpers_and_allow_project_checks() {
    assert!(last_reply_asks(&[
        (CleanEntryKind::User, "hi"),
        (CleanEntryKind::Assistant, "Want me to push?"),
    ]));
    assert!(!last_reply_asks(&[
        (CleanEntryKind::Assistant, "Want me to push?"),
        (CleanEntryKind::User, "yes"),
    ]));
    assert_eq!(clean_result(true, 2, 0), "Archived 2 sessions.");
    assert_eq!(
        clean_result(false, 1, 1),
        "Cleared 1 session. 1 operator session leaves once it reflects."
    );
    assert_eq!(clean_result(true, 0, 0), "Nothing to clean up.");

    let files = vec![
        FileWork {
            path: "a.rs".into(),
            status: "uncommitted".into(),
        },
        FileWork {
            path: "b.rs".into(),
            status: "uncommitted".into(),
        },
    ];
    let mine = BTreeSet::from(["a.rs".into()]);
    let own = own_files(&files, &mine);
    assert_eq!(own.len(), 1);
    assert_eq!(open_work_summary(&own, ""), "1 uncommitted file");

    assert_eq!(
        project_settings_path("/repo", "/wt"),
        Path::new("/repo/.claude/settings.local.json")
    );
    assert!(can_allow_project(
        true,
        "",
        false,
        "claude",
        &[json!({"type":"addRules","rules":[{"toolName":"Bash"}]})]
    ));
    assert!(!can_allow_project(
        true,
        "remote",
        false,
        "claude",
        &[json!({"type":"addRules","rules":[{"toolName":"Bash"}]})]
    ));
}

#[test]
fn user_commits_and_format_work_since() {
    let t = test_repo();
    let d = Direct::default();
    let dir = t.path().to_str().unwrap();
    d.git(dir, &["config", "user.email", "arthur@example.example"])
        .unwrap();
    let from = Utc::now() - ChronoDuration::hours(1);
    let to = Utc::now() + ChronoDuration::hours(1);
    let commits = user_commits(&d, dir, &from, &to);
    assert_eq!(commits.len(), 1);
    assert!(commits[0].contains("Don't Panic"), "got {commits:?}");

    let report = format_work_since(
        &from,
        &to,
        &["Tea".into()],
        &[],
        &[WorkRepo {
            path: dir.into(),
            commits,
            ..Default::default()
        }],
        |_, p| p.into(),
    );
    assert!(report.contains("Goals opened: Tea"));
    assert!(report.contains("Don't Panic"));

    let empty = format_work_since(&from, &to, &[], &[], &[], |_, p| p.into());
    assert!(empty.contains("Nothing recorded in this window."));
}

#[test]
fn files_lists_git_and_local_dir_and_host_runner_works() {
    use sb_hosts::{Cmd as HCmd, CmdResult, Ctx, FileInfo, Host, HostError, HostResult, Info, Load, Proc, Spec, State, Usage};
    use std::collections::HashMap;

    struct StubHost {
        local: bool,
        data: String,
    }
    impl Host for StubHost {
        fn name(&self) -> &str { if self.local { "" } else { "box" } }
        fn is_local(&self) -> bool { self.local }
        fn state(&self) -> State { State::Connected }
        fn info(&self, _: &Ctx) -> HostResult<Info> {
            Ok(Info { os: "darwin".into(), data: self.data.clone(), ..Default::default() })
        }
        fn run(&self, _: &Ctx, c: HCmd) -> HostResult<CmdResult> {
            let r = Local.run(Cmd {
                argv: c.argv,
                dir: c.dir,
                env: c.env,
                stdin: c.stdin,
                timeout: c.timeout,
                max: c.max,
            }).map_err(|e| HostError::Other(e.to_string()))?;
            Ok(CmdResult { out: r.out, err: r.err, code: r.code, cut: r.cut })
        }
        fn start(&self, _: Spec, _: Box<dyn Fn(&[u8]) + Send + Sync>) -> HostResult<Arc<dyn Proc>> {
            Err(HostError::Other("unused".into()))
        }
        fn read_file(&self, _: &Ctx, p: &str, _: i64) -> HostResult<Vec<u8>> {
            Ok(fs::read(p)?)
        }
        fn write_file(&self, _: &Ctx, p: &str, d: &[u8], _: u32) -> HostResult<()> {
            Ok(fs::write(p, d)?)
        }
        fn stat(&self, _: &Ctx, p: &str) -> HostResult<FileInfo> {
            let m = fs::metadata(p)?;
            Ok(FileInfo { dir: m.is_dir(), size: m.len() as i64, ..Default::default() })
        }
        fn remove(&self, _: &Ctx, p: &str) -> HostResult<()> { Ok(fs::remove_file(p)?) }
        fn remove_all(&self, _: &Ctx, p: &str) -> HostResult<()> { Ok(fs::remove_dir_all(p)?) }
        fn mkdir_all(&self, _: &Ctx, p: &str, _: u32) -> HostResult<()> { Ok(fs::create_dir_all(p)?) }
        fn real_path(&self, _: &Ctx, p: &str) -> HostResult<String> {
            Ok(real_path(Path::new(p)).to_string_lossy().into_owned())
        }
        fn copy_file(&self, _: &Ctx, a: &str, b: &str) -> HostResult<()> {
            fs::copy(a, b)?;
            Ok(())
        }
        fn temp_file(&self, _: &Ctx, prefix: &str) -> HostResult<String> {
            Local.temp_file_prefixed(prefix).map_err(|e| HostError::Other(e.to_string()))
        }
        fn read_at(&self, _: &Ctx, _: &str, _: i64, _: usize) -> HostResult<Vec<u8>> { Ok(vec![]) }
        fn append(&self, _: &Ctx, _: &str, _: &[u8]) -> HostResult<()> { Ok(()) }
        fn load(&self, _: &Ctx) -> HostResult<Load> { Ok(Load::default()) }
        fn usage(&self, _: &Ctx, _: &[i32]) -> HostResult<HashMap<i32, Usage>> { Ok(HashMap::new()) }
        fn relay(&self, _: &Ctx, p: u16) -> HostResult<u16> { Ok(p) }
    }

    let t = test_repo();
    let d = for_host(Arc::new(StubHost { local: true, data: String::new() }));
    let dir = t.path().to_str().unwrap();
    let files = d.files(dir);
    assert!(files.contains(&"magrathea/a.txt".to_owned()));
    assert!(files.contains(&".gitignore".to_owned()));

    let plain = tempfile::tempdir().unwrap();
    fs::create_dir_all(plain.path().join(".hidden")).unwrap();
    fs::create_dir_all(plain.path().join("node_modules/pkg")).unwrap();
    fs::create_dir_all(plain.path().join("src")).unwrap();
    fs::write(plain.path().join(".hidden/secret"), "x").unwrap();
    fs::write(plain.path().join("node_modules/pkg/index.js"), "x").unwrap();
    fs::write(plain.path().join("src/main.rs"), "fn main() {}").unwrap();
    let listed = Direct::default().files(plain.path().to_str().unwrap());
    assert_eq!(listed, vec!["src/main.rs"]);

    let local_h = StubHost { local: true, data: String::new() };
    assert_eq!(
        worktree_home_for_host(&local_h, Some(Path::new("/tmp/sb-data"))),
        "/tmp/sb-data/switchboard/worktrees"
    );
    let remote_h = StubHost { local: false, data: "/home/u/.local/share".into() };
    assert_eq!(
        worktree_home_for_host(&remote_h, None),
        "/home/u/.local/share/switchboard/worktrees"
    );
}

// ---- Hub/Agent/Hostd integration tests from archive_test.go & adopt_test.go ----

#[test]
#[ignore = "requires Hub state.json persistence (sb-core)"]
fn archive_restore() {}

#[test]
#[ignore = "requires Hub cleanWall + Archive/Remove (sb-core)"]
fn clean_up_mode() {}

#[test]
#[ignore = "requires Hub + mcpServer (sb-core/sb-mcp)"]
fn archived_to_dispatcher() {}

#[test]
#[ignore = "requires Hub + Agent + host reconnect (sb-core/sb-hosts-hub/sb-fakeagent)"]
fn a_message_to_an_idle_session_waits_for_its_host_and_goes_on_reconnect() {}

#[test]
#[ignore = "requires Hub transcript cache removal (sb-core)"]
fn removing_a_remote_session_drops_its_cached_transcript() {}

#[test]
#[ignore = "requires Agent proc exit state machine (sb-core)"]
fn a_link_that_drops_during_background_work_interrupts_the_session() {}

#[test]
#[ignore = "requires Hub knownFolder/startFolder (sb-core)"]
fn a_symlink_out_of_a_known_repo_on_a_host_needs_approval() {}

#[test]
#[ignore = "requires Hub state.json pending cleanups (sb-core)"]
fn cleanup_for_a_removed_session_survives_a_quit() {}

#[test]
#[ignore = "requires Hub remoteImageFile (sb-core/sb-hosts-hub)"]
fn images_for_codex_on_a_host_go_in_a_private_folder() {}

#[test]
#[ignore = "requires Hub host queue (sb-core/sb-hosts-hub)"]
fn work_queued_for_a_connected_host_runs_at_once() {}

#[test]
#[ignore = "requires Agent finishAdopt (sb-core)"]
fn an_adopt_finished_after_a_stop_leaves_the_session_stopped() {}

#[test]
#[ignore = "requires Hub + hostd cleanup queue (sb-core/sb-hostd)"]
fn a_cleanup_that_cannot_reach_its_host_is_kept() {}

#[test]
#[ignore = "requires Agent + Claude driver task tracking (sb-core/sb-drivers)"]
fn background_work_in_an_adopted_log_is_tracked() {}

#[test]
#[ignore = "requires Agent proc exit reaped handling (sb-core)"]
fn an_agent_the_helper_ended_for_quiet_is_not_shown_as_a_crash() {}

#[test]
#[ignore = "requires Hub StopAll + hostd (sb-core/sb-hostd)"]
fn quitting_before_a_host_is_set_up_keeps_its_helper_sessions_running() {}

#[test]
#[ignore = "requires Hub + hostd oldHelper connection sharing (sb-core/sb-hostd)"]
fn adopts_at_once_share_one_connection_to_an_older_helper() {}

#[test]
#[ignore = "requires Hub + Agent + host reconnect (sb-core/sb-hosts-hub/sb-fakeagent)"]
fn a_stopped_session_does_not_start_again_when_its_host_returns() {}
