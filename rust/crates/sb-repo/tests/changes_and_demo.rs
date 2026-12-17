use sb_repo::changes::*;
use sb_repo::demo_changes::*;
use sb_repo::diff::*;
use sb_repo::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const GUIDE_PATCH: &str = r#"diff --git a/src/drive/improbability.go b/src/drive/improbability.go
index 1111111..2222222 100644
--- a/src/drive/improbability.go
+++ b/src/drive/improbability.go
@@ -8,4 +8,5 @@ type Config struct {
 func Jump(cfg Config) time.Duration {
-	return time.Duration(cfg.JumpMinutes) * time.Second
+	return time.Duration(cfg.JumpMinutes) * time.Minute
+	// 42
 }
\ No newline at end of file
diff --git a/src/babel/fish.go b/src/babel/fish.go
new file mode 100644
index 0000000..3333333
--- /dev/null
+++ b/src/babel/fish.go
@@ -0,0 +1,2 @@
+package babel
+
diff --git a/docs/vogon-poetry.md b/docs/vogon-poetry.md
deleted file mode 100644
index 4444444..0000000
--- a/docs/vogon-poetry.md
+++ /dev/null
@@ -1,3 +0,0 @@
-Oh freddled gruntbuggly,
-Thy micturations are to me
-As plurdled gabbleblotchits
diff --git a/src/deep_thought.go b/src/deep-thought/answer.go
similarity index 90%
rename from src/deep_thought.go
rename to src/deep-thought/answer.go
index 5555555..6666666 100644
--- a/src/deep_thought.go
+++ b/src/deep-thought/answer.go
@@ -3 +3 @@
-func Answer() int { return 42 }
+func Answer() int { return 6 * 7 }
diff --git a/assets/towel.png b/assets/towel.png
new file mode 100644
index 0000000..7777777
Binary files /dev/null and b/assets/towel.png differ
diff --git "a/guide/don\303\250t panic.txt" "b/guide/don\303\250t panic.txt"
index 8888888..9999999 100644
--- "a/guide/don\303\250t panic.txt"
+++ "b/guide/don\303\250t panic.txt"
@@ -1 +1 @@
-Mostly harmless
+Mostly harmless, mostly
"#;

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

#[test]
fn parsing_a_patch_gives_each_file_its_status_stats_and_line_numbers() {
    let files = parse_patch(GUIDE_PATCH, DiffLimits::default());
    let wants = [
        ("src/drive/improbability.go", "", b'M', 2, 1, false),
        ("src/babel/fish.go", "", b'A', 2, 0, false),
        ("docs/vogon-poetry.md", "", b'D', 0, 3, false),
        (
            "src/deep-thought/answer.go",
            "src/deep_thought.go",
            b'R',
            1,
            1,
            false,
        ),
        ("assets/towel.png", "", b'A', 0, 0, true),
        ("guide/donèt panic.txt", "", b'M', 1, 1, false),
    ];
    assert_eq!(files.len(), wants.len());
    for (i, w) in wants.iter().enumerate() {
        let f = &files[i];
        assert_eq!(
            (
                f.path.as_str(),
                f.old_path.as_str(),
                f.status,
                f.added,
                f.deleted,
                f.binary
            ),
            *w,
            "file {i}"
        );
    }
    let drive = &files[0].lines;
    assert_eq!(drive.len(), 7);
    assert_eq!(drive[0].kind, b'@');
    assert_eq!(drive[5].new, 11);
    assert_eq!(drive[6].kind, b'\\');
    assert_eq!((drive[1].kind, drive[1].old, drive[1].new), (b' ', 8, 8));
    assert_eq!((drive[2].kind, drive[2].old, drive[2].new), (b'-', 9, 0));
    assert!(drive[2].text.contains("time.Second"));
    assert_eq!((drive[4].kind, drive[4].new, drive[4].old), (b'+', 10, 0));
    assert_eq!(drive[4].text, "\t// 42");
    assert_eq!((files[2].lines[3].kind, files[2].lines[3].old), (b'-', 3));
    assert!(files[4].lines.is_empty());
}

#[test]
fn patch_limits_clip_long_files_long_lines_and_the_whole_diff() {
    let mut b = String::new();
    for name in ["towel.txt", "marvin.txt", "trillian.txt"] {
        b.push_str(&format!(
            "diff --git a/{name} b/{name}\nnew file mode 100644\n--- /dev/null\n+++ b/{name}\n@@ -0,0 +1,50 @@\n"
        ));
        for i in 0..50 {
            b.push_str(&format!("+line {i} {}\n", "42".repeat(100)));
        }
    }
    let files = parse_patch(
        &b,
        DiffLimits {
            file_lines: 21,
            total_lines: 40,
            line_bytes: 30,
        },
    );
    assert_eq!(files.len(), 3);
    let towel = &files[0];
    assert_eq!(towel.added, 50);
    assert_eq!(towel.lines.len(), 21);
    assert_eq!(towel.more, 30);
    assert!(!towel.too_large);
    let l = &towel.lines[1].text;
    assert!(l.len() <= 30 + "…".len() && l.ends_with('…'), "got {l:?}");
    let marvin = &files[1];
    assert!(!marvin.too_large && marvin.lines.len() == 21);
    let trillian = &files[2];
    assert!(trillian.too_large && trillian.lines.is_empty() && trillian.added == 50);
}

#[test]
fn changes_since_the_checkpoint_include_untracked_files_and_skip_ignored_ones() {
    let t = test_repo();
    let dir = t.path().to_str().unwrap();
    let d = Direct::default();
    fs::write(t.path().join("magrathea/a.txt"), "before the session\n").unwrap();
    let sha = d.checkpoint(dir, &checkpoint_ref("zaphod", 0)).unwrap();
    fs::write(
        t.path().join("magrathea/a.txt"),
        "before the session\nby the session\n",
    )
    .unwrap();
    fs::write(t.path().join("heart-of-gold.go"), "package gold\n").unwrap();
    fs::write(t.path().join("drive.log"), "ignored\n").unwrap();
    fs::write(t.path().join("towel.bin"), [0u8, 1, 2, 0, 42]).unwrap();

    let sub = t.path().join("magrathea");
    let c = compute_changes(
        &d,
        "",
        sub.to_str().unwrap(),
        &["".into(), sha],
        DiffLimits::default(),
    );
    assert!(c.err.is_empty() && !c.no_git, "err={} no_git={}", c.err, c.no_git);
    let got: BTreeMap<_, _> = c.files.iter().map(|f| (f.path.as_str(), f)).collect();
    assert_eq!(got.len(), 3, "files: {got:?}");
    let a = got["magrathea/a.txt"];
    assert_eq!((a.status, a.added, a.deleted), (b'M', 1, 0));
    let g = got["heart-of-gold.go"];
    assert_eq!((g.status, g.added), (b'A', 1));
    assert!(got["towel.bin"].binary);
    assert_eq!((c.added, c.deleted), (2, 0));
    let st = d.git(dir, &["status", "--porcelain"]).unwrap();
    assert!(st.contains("?? heart-of-gold.go"), "status: {st:?}");
}

#[test]
fn a_new_session_does_not_show_changes_an_earlier_session_left_in_the_folder() {
    let t = test_repo();
    let dir = t.path().to_str().unwrap();
    let d = Direct::default();
    let arthur = d.checkpoint(dir, &checkpoint_ref("arthur", 0)).unwrap();
    fs::write(t.path().join("heart-of-gold.go"), "package gold\n").unwrap();

    let c = compute_changes(&d, "", dir, &[arthur], DiffLimits::default());
    assert_eq!(c.files.len(), 1);

    let c = compute_changes(&d, "", dir, &[], DiffLimits::default());
    assert!(!c.no_git && c.err.is_empty() && c.files.is_empty() && c.added + c.deleted == 0);

    let c = compute_changes(&d, "", dir, &["".into()], DiffLimits::default());
    assert!(c.files.is_empty());
}

#[test]
fn a_folder_outside_git_says_it_cannot_track_changes() {
    let t = tempfile::tempdir().unwrap();
    let d = Direct::default();
    let c = compute_changes(
        &d,
        "",
        t.path().to_str().unwrap(),
        &[],
        DiffLimits::default(),
    );
    assert!(c.no_git);
}

#[test]
fn an_edit_right_after_a_commit_with_the_same_size_still_shows_seconds_later() {
    let t = test_repo();
    let dir = t.path().to_str().unwrap();
    let d = Direct::default();
    let env = [
        "GIT_AUTHOR_NAME=Ford Prefect",
        "GIT_AUTHOR_EMAIL=ford@example.example",
        "GIT_COMMITTER_NAME=Ford Prefect",
        "GIT_COMMITTER_EMAIL=ford@example.example",
    ]
    .map(String::from);
    let drive = t.path().join("improbability.go");
    fs::write(&drive, "42 * time.Second\n").unwrap();
    d.git_env(dir, &env, &["add", "-A"], true).unwrap();
    d.git_env(dir, &env, &["commit", "-q", "-m", "jump"], true)
        .unwrap();
    let sha = d.checkpoint(dir, &checkpoint_ref("ford", 0)).unwrap();
    fs::write(&drive, "42 * time.Minute\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let c = compute_changes(&d, "", dir, &[sha], DiffLimits::default());
    assert_eq!(c.files.len(), 1);
    assert_eq!(c.files[0].added, 1);
}

#[test]
fn opening_changes_never_shows_a_result_computed_before_the_sessions_checkpoint() {
    let t = test_repo();
    let dir = t.path().to_str().unwrap();
    let d = Direct::default();
    fs::write(t.path().join("vogon-poetry.md"), "Oh freddled gruntbuggly\n").unwrap();
    let mut cache = ChangeCache::default();
    let arthurs = Changes {
        files: vec![FileDiff {
            path: "vogon-poetry.md".into(),
            status: b'A',
            added: 1,
            ..Default::default()
        }],
        added: 1,
        ..Default::default()
    };
    cache.set("trillian", arthurs, true);
    let cp = d.checkpoint(dir, &checkpoint_ref("trillian", 0)).unwrap();
    assert!(cache.get("trillian", &[cp]).is_none());
}

#[test]
fn churn_and_generated_files_are_flagged_so_a_one_line_fix_stands_out() {
    let cases = [
        (
            FileDiff {
                path: "internal/auth/testdata/redirect_cases.txt".into(),
                added: 8000,
                deleted: 8000,
                ..Default::default()
            },
            "large change",
        ),
        (
            FileDiff {
                path: "web/package-lock.json".into(),
                added: 12,
                deleted: 3,
                ..Default::default()
            },
            "generated",
        ),
        (
            FileDiff {
                path: "go.sum".into(),
                added: 2,
                deleted: 2,
                ..Default::default()
            },
            "generated",
        ),
        (
            FileDiff {
                path: "api/towel.pb.go".into(),
                added: 40,
                ..Default::default()
            },
            "generated",
        ),
        (
            FileDiff {
                path: "big.bin".into(),
                too_large: true,
                ..Default::default()
            },
            "large change",
        ),
        (
            FileDiff {
                path: "internal/auth/redirect.go".into(),
                added: 1,
                deleted: 1,
                ..Default::default()
            },
            "",
        ),
    ];
    for (fd, want) in cases {
        assert_eq!(file_flag(&fd), want, "path {}", fd.path);
    }
}

#[test]
fn build_demo_repo_creates_expected_git_repo_and_changes() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("heart-of-gold");
    build_demo_repo(&dir).unwrap();
    let d = Direct::default();
    let dir_s = dir.to_str().unwrap();
    assert_eq!(d.branch(dir_s).unwrap(), "fix-login-redirect");
    assert_eq!(
        d.git(dir_s, &["remote", "get-url", "origin"]).unwrap(),
        "https://github.com/example/heart-of-gold.git"
    );
    assert!(!Path::new(&dir).join("internal/auth/allowlist.go").exists());
    assert!(Path::new(&dir).join("server.log").exists());

    let head = d.git(dir_s, &["rev-parse", "HEAD"]).unwrap();
    let c = compute_changes(&d, "", dir_s, &[head], DiffLimits::default());
    assert!(c.err.is_empty() && !c.no_git);
    let by_path: BTreeMap<_, _> = c.files.iter().map(|f| (f.path.as_str(), f)).collect();
    assert!(by_path.contains_key(DEMO_REDIRECT_PATH));
    assert!(by_path.contains_key(DEMO_REDIRECT_TEST_PATH));
    assert!(by_path.contains_key(DEMO_CASES_PATH));
    assert!(by_path.contains_key("docs/login.md"));
    assert!(by_path.contains_key("web/src/LoginForm.tsx"));
    assert!(by_path.contains_key("internal/auth/allowlist.go"));
    assert!(!by_path.contains_key("server.log"));
    assert_eq!(by_path["internal/auth/allowlist.go"].status, b'D');
    assert_eq!(by_path[DEMO_REDIRECT_TEST_PATH].status, b'A');
    assert_eq!(file_flag(by_path[DEMO_CASES_PATH]), "large change");
}

#[test]
#[ignore = "caution UI diffview (sb-ui)"]
fn the_diff_view_only_builds_rows_for_the_visible_window() {}

#[test]
#[ignore = "caution UI changes_view keybindings (sb-ui)"]
fn arrows_and_jk_move_between_files_while_changes_is_open() {}
