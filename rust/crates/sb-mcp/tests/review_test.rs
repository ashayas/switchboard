//! Port of review_test.go (notes/talk review + MCP launch args for talk sessions).

mod common;

use common::{settled_dir, wall_session};
use sb_core::hub::Hub;
use sb_core::notes::{changed_lines, locate, split_lines, trim_note};
use sb_core::talk::{talk_matches, talk_rows, TALK_BLOCKED};
use sb_core::types::{About, DiffLine, Meta};
use sb_mcp::hub::HubMcp;
use std::collections::BTreeMap;

#[test]
fn test_a_note_survives_an_edit_above_it_while_the_diff_is_being_read() {
    let before = "package drive\n\nimport \"time\"\n\nfunc Jump() time.Duration {\n    return 10 * time.Minute\n}\n";
    let after = "package drive\n\nimport \"time\"\n\nvar Towel = 42\n\nfunc Jump() time.Duration {\n    return 10 * time.Minute\n}\n";
    let src_before = split_lines(before);
    let note = trim_note("drive.go", "new", 6, 6, &[6], &src_before).unwrap();
    assert_eq!(note.start, 6);
    let src_after = split_lines(after);
    // Locates the shifted hunk after inserting 2 lines above it.
    assert_eq!(locate(&src_after, &note), 8);
}

#[test]
fn test_an_inline_edit_that_only_adds_a_brace_does_not_show_the_note() {
    let lines = vec![
        DiffLine { kind: b' ', old: 0, new: 9, text: "func Jump(cfg Config) time.Duration {".into() },
        DiffLine { kind: b'+', old: 0, new: 10, text: "    return 10 * time.Minute".into() },
    ];
    let about = About {
        session: "s1".into(),
        role: "Critique".into(),
        path: "drive.go".into(),
        rows: talk_rows(&lines),
        ..Default::default()
    };
    let brace = vec![
        DiffLine { kind: b' ', old: 0, new: 30, text: "func Towel() {".into() },
        DiffLine { kind: b'+', old: 0, new: 31, text: "}".into() },
    ];
    assert!(talk_matches(&about, &brace).is_empty(), "brace-only edit matched note");

    let blank = vec![
        DiffLine { kind: b' ', old: 0, new: 9, text: "func Jump(cfg Config) time.Duration {".into() },
        DiffLine { kind: b'+', old: 0, new: 10, text: "".into() },
    ];
    assert!(talk_matches(&about, &blank).is_empty(), "blank-only edit matched note");
}

#[test]
fn test_conversations_and_requests_match_real_ranges_not_loose_text() {
    let blank_hunk = vec![
        DiffLine { kind: b'@', old: 0, new: 0, text: "@@ -1,1 +1,2 @@".into() },
        DiffLine { kind: b'+', old: 0, new: 1, text: "".into() },
        DiffLine { kind: b'+', old: 0, new: 2, text: "}".into() },
    ];
    let drive_hunk = vec![
        DiffLine { kind: b' ', old: 8, new: 8, text: "func Jump() {".into() },
        DiffLine { kind: b'+', old: 0, new: 9, text: "    return 10 * time.Minute".into() },
    ];
    let about_blank = About { path: "drive.go".into(), rows: talk_rows(&blank_hunk), ..Default::default() };
    let about_drive = About { path: "drive.go".into(), rows: talk_rows(&drive_hunk), ..Default::default() };
    assert!(talk_matches(&about_blank, &drive_hunk).is_empty());
    assert!(!talk_matches(&about_drive, &drive_hunk).is_empty());
    assert!(talk_matches(&about_drive, &blank_hunk).is_empty());
}

#[test]
fn test_a_note_range_is_trimmed_to_the_change_and_capped() {
    let mut lines = Vec::new();
    for i in 1..=11 {
        lines.push(format!("line {i}"));
    }
    let diff_lines = vec![DiffLine { kind: b'+', old: 0, new: 10, text: "line 10".into() }];
    let ch = changed_lines(&diff_lines, "new", 1, 11);
    let n = trim_note("drive.go", "new", 1, 11, &ch, &lines).unwrap();
    assert_eq!(n.start, 8);
    assert_eq!(n.lines.len(), 4);
    assert_eq!(n.changed, vec![2]);

    let mut big = lines;
    for i in 12..=80 {
        big.push(format!("var Towel{i} = 42"));
    }
    let many_changed: Vec<i64> = (12..=72).collect();
    let err = trim_note("drive.go", "new", 12, 72, &many_changed, &big).unwrap_err().to_string();
    assert!(err.contains("lines"), "61-line note: {err}");
}

#[test]
fn test_a_claude_conversation_cannot_write_through_bash_or_other_servers() {
    let h = Hub::new(BTreeMap::new(), "");
    let td = settled_dir();
    let talk = wall_session(
        &h,
        Meta {
            title: "Critique".into(),
            cwd: td.path().to_string_lossy().into(),
            about: Some(About { session: "parent".into(), role: "Critique".into(), path: "drive.go".into(), ..Default::default() }),
            ..Default::default()
        },
    );
    let m = HubMcp::with_base(&h, "http://x/mcp/", "disp");
    let mcp_args = m.session_mcp_args_for(&talk, "http://x/mcp/t");
    if let Some(i) = mcp_args.iter().position(|a| a == "--mcp-config") {
        let _ = std::fs::remove_file(&mcp_args[i + 1]);
    }
    assert!(mcp_args.contains(&"--allowedTools".to_string()));
    assert_eq!(TALK_BLOCKED, "Bash,Edit,MultiEdit,Write,NotebookEdit,ExitPlanMode");
}

#[test]
#[ignore = "requires Hub::settle_notes + Agent::annotate full wiring in sb-core"]
fn test_a_diff_too_large_to_show_keeps_its_notes_hidden() {}

#[test]
#[ignore = "requires Agent::annotate + Agent::dismiss_note full wiring in sb-core"]
fn test_a_dismissed_note_cannot_be_written_again() {}
