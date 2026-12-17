use sb_repo::*;
use std::collections::BTreeMap;
fn lines(added: &str, removed: &[&str]) -> Lines {
    Lines {
        added: [(added.into(), true)].into(),
        removed: removed.iter().map(|s| (s.to_string(), true)).collect(),
    }
}
#[test]
fn a_hunk_goes_to_the_session_whose_edits_wrote_its_lines() {
    let mut me = lines("x := compute()", &[]);
    me.added.insert("".into(), true);
    let other = BTreeMap::from([("Trillian".into(), lines("y := other()", &[]))]);
    for (hunk, want) in [
        (vec!["+x := compute()", "+"], Verdict::Mine),
        (vec!["+y := other()"], Verdict::NotMine),
        (vec!["+z := 3"], Verdict::NotMine),
        (vec!["+x := compute()", "+y := other()"], Verdict::Unsure),
        (vec!["+x := compute()", "+z := 3"], Verdict::Unsure),
        (vec!["+"], Verdict::Mine),
    ] {
        assert_eq!(
            attribute(
                &Hunk {
                    head: "@@ -1 +1 @@".into(),
                    lines: hunk.iter().map(|s| s.to_string()).collect()
                },
                Some(&me),
                &other
            )
            .0,
            want
        );
    }
    let h = |ls: &[&str]| Hunk {
        head: String::new(),
        lines: ls.iter().map(|s| s.to_string()).collect(),
    };
    assert_eq!(
        attribute(
            &h(&["+x := compute()"]),
            Some(&me),
            &BTreeMap::from([("Trillian".into(), lines("x := compute()", &[]))])
        )
        .0,
        Verdict::Unsure
    );
    assert_eq!(
        attribute(
            &h(&["-x := compute()", "+x := 2"]),
            Some(&me),
            &BTreeMap::from([("Trillian".into(), lines("x := 2", &["x := compute()"]))])
        ),
        (Verdict::NotMine, String::new())
    );
}
#[test]
fn a_long_diff_line_is_cut_and_the_rest_is_kept() {
    let long = "x".repeat(LINE_CLIP + 50);
    assert_eq!(
        clip_lines(
            format!("diff --git a/f b/f\n+{long}\n+short\n").as_bytes(),
            LINE_CLIP
        ),
        format!("diff --git a/f b/f\n+{}\n+short\n", &long[..LINE_CLIP - 1]).as_bytes()
    );
}
#[test]
fn git_on_this_mac_has_no_time_limit_and_on_a_host_a_long_one() {
    use std::sync::Mutex;
    struct Timed {
        local: bool,
        timeouts: Mutex<Vec<std::time::Duration>>,
    }
    impl Runner for Timed {
        fn is_local(&self) -> bool {
            self.local
        }
        fn run(&self, c: Cmd) -> anyhow::Result<Output> {
            self.timeouts.lock().unwrap().push(c.timeout);
            Local.run(c)
        }
    }
    for local in [true, false] {
        let d = Direct {
            runner: Timed {
                local,
                timeouts: Mutex::new(vec![]),
            },
        };
        d.root(tempfile::tempdir().unwrap().path().to_str().unwrap());
        for t in d.runner.timeouts.lock().unwrap().iter() {
            if local {
                assert!(t.is_zero())
            } else {
                assert!(*t >= std::time::Duration::from_secs(1800));
            }
        }
    }
}
fn sh(dir: &std::path::Path, script: &str) -> String {
    let out = std::process::Command::new("sh")
        .args(["-c", script])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into()
}
fn fixture() -> (tempfile::TempDir, Worktree) {
    let t = tempfile::tempdir().unwrap();
    sh(t.path(),"git init -q -b main repo && cd repo && git config user.email t@t && git config user.name t && echo a > f && git add f && git commit -qm init && git worktree add -q -b switchboard/x ../wt");
    let w = Worktree {
        cwd: t.path().join("wt").to_string_lossy().into(),
        repo: t.path().join("repo").to_string_lossy().into(),
        worktree: t.path().join("wt").to_string_lossy().into(),
        branch: "switchboard/x".into(),
        ignored: vec![],
    };
    (t, w)
}
#[test]
fn a_worktree_check_that_cannot_stat_the_worktree_says_so() {
    struct Flaky {
        missing: bool,
    }
    impl Runner for Flaky {
        fn is_local(&self) -> bool {
            false
        }
        fn run(&self, c: Cmd) -> anyhow::Result<Output> {
            Local.run(c)
        }
        fn stat(&self, _: &str) -> anyhow::Result<bool> {
            if self.missing {
                Err(std::io::Error::from(std::io::ErrorKind::NotFound).into())
            } else {
                anyhow::bail!("the host did not answer in 2m0s")
            }
        }
    }
    let w = Worktree {
        cwd: "/nowhere/wt".into(),
        repo: "/nowhere/repo".into(),
        worktree: "/nowhere/wt".into(),
        ..Default::default()
    };
    let d = Direct {
        runner: Flaky { missing: false },
    };
    assert!(d.leftovers(&w).is_err());
    assert!(d.conflicts(&w).is_err());
    assert_eq!(
        Direct {
            runner: Flaky { missing: true }
        }
        .leftovers(&w)
        .unwrap(),
        ""
    );
}
#[test]
fn leftovers_that_cannot_be_read_are_an_error_not_nothing() {
    let (t, w) = fixture();
    sh(
        t.path(),
        "cd wt && echo b > f && git commit -qam work && echo c > f",
    );
    let left = Direct::default().leftovers(&w).unwrap();
    assert!(left.contains("uncommitted") && left.contains("1 commit not merged"));
    struct Failing {
        fail: String,
    }
    impl Runner for Failing {
        fn is_local(&self) -> bool {
            true
        }
        fn run(&self, c: Cmd) -> anyhow::Result<Output> {
            if c.argv.contains(&self.fail) {
                anyhow::bail!("ssh: connection reset")
            }
            Local.run(c)
        }
    }
    for sub in ["status", "rev-list"] {
        assert!(Direct {
            runner: Failing { fail: sub.into() }
        }
        .leftovers(&w)
        .is_err())
    }
}
#[test]
fn leftovers_work_when_origin_head_points_at_a_branch_that_is_gone() {
    let (t, w) = fixture();
    sh(
        t.path(),
        "cd repo && git symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/master",
    );
    assert_eq!(Direct::default().leftovers(&w).unwrap(), "");
}
#[test]
fn leftovers_do_not_count_commits_already_pushed() {
    let (t, w) = fixture();
    sh(t.path(),"git init -q --bare origin.git && cd repo && git remote add origin ../origin.git && git push -q origin main && cd ../wt && echo b > f && git commit -qam improbable && git push -q -u origin HEAD");
    assert_eq!(Direct::default().leftovers(&w).unwrap(), "");
    sh(
        t.path(),
        "cd wt && echo c > f && git commit -qam 'forty two'",
    );
    assert!(Direct::default()
        .leftovers(&w)
        .unwrap()
        .contains("1 commit not merged"));
}
#[test]
fn worktree_setup() {
    let (t, mut w) = fixture();
    sh(t.path(),"cd repo && printf '.env\n*.local\n.claude/\ndeps/\nlater\n' > .gitignore && git add .gitignore && git commit -qm ignore && echo secret > .env && mkdir -p config .claude && echo x > config/db.local && echo y > config/other.txt && echo '{}' > .claude/settings.local.json && cd ../wt && git merge -q main");
    let d = Direct::default();
    let out = d.setup_worktree(&SetupIn {
        repo: w.repo.clone(),
        top: w.worktree.clone(),
        copy: vec![
            ".claude/settings.local.json".into(),
            ".env".into(),
            "config/*.local".into(),
        ],
        command: "mkdir deps && echo installed".into(),
    });
    assert_eq!(out.err, "");
    for f in [
        ".env",
        "config/db.local",
        ".claude/settings.local.json",
        "deps",
    ] {
        assert!(std::path::Path::new(&w.worktree).join(f).exists());
    }
    assert!(!std::path::Path::new(&w.worktree)
        .join("config/other.txt")
        .exists());
    w.ignored = out.ignored;
    assert_eq!(d.leftovers(&w).unwrap(), "");
    sh(t.path(), "echo z > wt/later");
    assert!(d
        .leftovers(&w)
        .unwrap()
        .contains("1 git-ignored file (later)"));
    let out = d.setup_worktree(&SetupIn {
        top: w.worktree,
        command: "echo first && echo last >&2 && exit 3".into(),
        ..Default::default()
    });
    assert!(out.err.contains("exited with status 3") && out.tail.contains("last"));
}
#[test]
fn add_worktree_base() {
    let (t, w) = fixture();
    sh(t.path(),"cd repo && git worktree remove --force ../wt && git branch -D switchboard/x && git branch feature && echo b > f && git commit -qam second && git update-ref refs/remotes/origin/main HEAD~1 && git update-ref refs/remotes/origin/topic HEAD~1 && git symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/main && git remote add origin ../missing");
    let d = Direct::default();
    let b = d.bases(&w.repo).unwrap();
    assert_eq!(b.default, "origin/main");
    assert_eq!(b.local, vec!["feature", "main"]);
    assert_eq!(b.remote, vec!["origin/topic"]);
    let head = d.git(&w.repo, &["rev-parse", "HEAD"]).unwrap();
    let first = d.git(&w.repo, &["rev-parse", "HEAD~1"]).unwrap();
    for (base, want, note) in [
        ("", head.as_str(), "started from local HEAD"),
        ("feature", first.as_str(), ""),
        (
            "origin/topic",
            first.as_str(),
            "the last fetched origin/topic",
        ),
    ] {
        let a = d
            .add_worktree(
                &w.repo,
                t.path().to_str().unwrap(),
                &slug(&format!("x{base}")),
                base,
            )
            .unwrap();
        assert_eq!(d.git(&a.path, &["rev-parse", "HEAD"]).unwrap(), want);
        assert!(a.note.contains(note));
        if note.is_empty() {
            assert!(a.note.is_empty())
        }
    }
}
#[test]
fn staging_a_session_leaves_another_sessions_hunk_in_the_same_file_unstaged() {
    let t = tempfile::tempdir().unwrap();
    let base: Vec<_> = (0..30)
        .map(|i| {
            format!(
                "line {}{}",
                (b'a' + i % 26) as char,
                (b'0' + i / 26) as char
            )
        })
        .collect();
    let f = t.path().join("f.txt");
    std::fs::write(&f, base.join("\n") + "\n").unwrap();
    sh(t.path(),"git init -q -b main . && git config user.email t@t && git config user.name t && git add f.txt && git commit -qm init");
    let mut edited = base.clone();
    edited[2] = "mine one".into();
    edited[25] = "theirs one".into();
    std::fs::write(&f, edited.join("\n") + "\n").unwrap();
    let new = t.path().join("new.txt");
    std::fs::write(&new, "brand new\n").unwrap();
    let mut me = Claims {
        name: "Arthur".into(),
        files: BTreeMap::from([
            (f.to_string_lossy().into(), lines("mine one", &[&base[2]])),
            (new.to_string_lossy().into(), lines("brand new", &[])),
        ]),
    };
    let mut them = Claims {
        name: "Trillian".into(),
        files: BTreeMap::from([(
            f.to_string_lossy().into(),
            lines("theirs one", &[&base[25]]),
        )]),
    };
    let d = Direct::default();
    let out = d
        .stage_session(t.path().to_str().unwrap(), &me, &[them.clone()])
        .unwrap();
    assert_eq!((out.files, out.hunks), (2, 2));
    let staged = sh(t.path(), "git diff --cached -U0");
    assert!(
        staged.contains("+mine one")
            && staged.contains("+brand new")
            && !staged.contains("theirs one")
    );
    let left = sh(t.path(), "git diff -U0");
    assert!(left.contains("+theirs one") && !left.contains("mine one"));
    sh(t.path(), "git reset -q");
    edited[2] = "shared line".into();
    me.files
        .get_mut(f.to_str().unwrap())
        .unwrap()
        .added
        .insert("shared line".into(), true);
    let l = them.files.get_mut(f.to_str().unwrap()).unwrap();
    l.removed.insert("mine one".into(), true);
    l.added.insert("shared line".into(), true);
    l.added.insert("line c0 again".into(), true);
    edited[3] = "line c0 again".into();
    std::fs::write(&f, edited.join("\n") + "\n").unwrap();
    let e = d
        .stage_session(t.path().to_str().unwrap(), &me, &[them])
        .unwrap_err();
    assert!(e.downcast_ref::<StageError>().is_some());
    assert_eq!(sh(t.path(), "git diff --cached"), "");
}
#[test]
fn restoring_a_checkpoint_puts_the_files_back_and_leaves_the_branch_and_index_alone() {
    let (t, w) = fixture();
    let dir = std::path::Path::new(&w.repo);
    std::fs::write(dir.join(".gitignore"), "*.log\n").unwrap();
    sh(
        t.path(),
        "cd repo && git add .gitignore && git commit -qm ignore",
    );
    std::fs::write(dir.join("f"), "staged").unwrap();
    sh(t.path(), "cd repo && git add f");
    std::fs::write(dir.join("f"), "two").unwrap();
    std::fs::write(dir.join("towel.txt"), "mine").unwrap();
    let d = Direct::default();
    let before = d.git(&w.repo, &["status", "--porcelain"]).unwrap();
    let sha = d.checkpoint(&w.repo, &checkpoint_ref("s1", 0)).unwrap();
    std::fs::write(dir.join("f"), "agent").unwrap();
    std::fs::write(dir.join("new.go"), "package magrathea").unwrap();
    std::fs::remove_file(dir.join("towel.txt")).unwrap();
    std::fs::write(dir.join("build.log"), "ignored").unwrap();
    d.restore(&w.repo, &sha).unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("f")).unwrap(), "two");
    assert_eq!(
        std::fs::read_to_string(dir.join("towel.txt")).unwrap(),
        "mine"
    );
    assert!(!dir.join("new.go").exists());
    assert_eq!(
        std::fs::read_to_string(dir.join("build.log")).unwrap(),
        "ignored"
    );
    assert_eq!(d.git(&w.repo, &["status", "--porcelain"]).unwrap(), before);
    assert_eq!(d.branch(&w.repo).unwrap(), "main");
    d.drop_checkpoints(&w.repo, "s1");
    assert_eq!(
        d.git(&w.repo, &["for-each-ref", "refs/switchboard/"])
            .unwrap(),
        ""
    );
}
#[test]
fn next_step() {
    use sb_repo::finish::*;
    use FinishStep::*;
    for (d, a, p, w) in [
        (0, 0, "", Empty),
        (0, 2, "", Open),
        (0, -1, "", Open),
        (3, 0, "", Commit),
        (3, 2, "", Commit),
        (0, 2, "open", Show),
        (1, 2, "open", CommitPush),
        (1, 2, "opened", CommitPush),
        (1, 2, "merged", Show),
        (0, 0, "closed", Show),
    ] {
        assert_eq!(next_step(d, a, p), w)
    }
}
#[test]
fn parse_draft() {
    use sb_repo::finish::*;
    let reply="I read CLAUDE.md and the template.\n\n```\n<<<commit>>>\nFix login redirect\n\nKeeps the return URL.\n<<<title>>>\n  Fix login redirect  \n<<<body>>>\n## Summary\n\nKeeps the <<<return>>> URL.\n<<<end>>>\n```\n";
    let d = parse_draft(reply, &["commit", "title", "body"]).unwrap();
    assert_eq!(d.commit, "Fix login redirect\n\nKeeps the return URL.");
    assert_eq!(d.title, "Fix login redirect");
    assert_eq!(d.body, "## Summary\n\nKeeps the <<<return>>> URL.");
    let d = parse_draft(
        "<<<title>>>\nfirst\n<<<end>>>\n<<<title>>>\nsecond\n<<<body>>>\n<<<end>>>",
        &["title", "body"],
    )
    .unwrap();
    assert_eq!(d.title, "second");
    assert_eq!(d.body, "");
    for bad in [
        "Sure, here it is.",
        "<<<commit>>>\nFix\n<<<title>>>\nFix\n<<<body>>>\ncut off",
        "<<<commit>>>\n\n<<<end>>>",
    ] {
        assert!(parse_draft(bad, &["commit"]).is_err());
    }
}
#[test]
fn keep_reasons() {
    use sb_repo::cleanup::*;
    for f in [
        CleanFacts {
            open: "2 uncommitted files".into(),
            ..Default::default()
        },
        CleanFacts {
            open_pr: "https://github.com/o/r/pull/12505".into(),
            ..Default::default()
        },
        CleanFacts {
            pushed_no_pr: "capabilities-ux".into(),
            ..Default::default()
        },
        CleanFacts {
            asks: true,
            ..Default::default()
        },
        CleanFacts {
            servers: vec![("node".into(), 5173)],
            ..Default::default()
        },
        CleanFacts {
            unchecked: vec!["its PR".into()],
            ..Default::default()
        },
    ] {
        assert_eq!(keep_reasons(&f).len(), 1)
    }
    assert!(keep_reasons(&CleanFacts::default()).is_empty())
}
#[test]
fn plan_cleanup() {
    use sb_repo::cleanup::*;
    let rows = plan_cleanup(
        &[
            ("a", "Ship SSO", true, vec![]),
            ("b", "Ship SSO", true, vec!["open PR x"]),
            ("c", "Billing", true, vec![]),
            ("d", "Billing", false, vec![]),
            ("e", "", true, vec![]),
            ("f", "", true, vec!["its last reply asks you something"]),
            ("g", "", false, vec![]),
        ]
        .into_iter()
        .map(|(title, goal, finished, keep)| CleanSession {
            title: title.into(),
            goal: goal.into(),
            finished,
            keep: keep.into_iter().map(String::from).collect(),
            ..Default::default()
        })
        .collect::<Vec<_>>(),
    );
    assert_eq!(
        rows.iter()
            .map(|r| format!("{}{}", r.title(), if r.clear() { "+" } else { "-" }))
            .collect::<Vec<_>>()
            .join(" "),
        "e+ Ship SSO- f-"
    );
    assert_eq!(rows[1].reasons(), vec!["b: open PR x"]);
}
#[test]
fn reply_asks() {
    for (t, w) in [
        ("Pushed the branch. Want me to open the PR?", true),
        ("Done.\n\n## Open questions\n1. Keep the old flag", true),
        ("Merged and cleaned up the worktree.", false),
        ("Fixed it.\n```go\nif ok? {\n```\nTests pass.", false),
        (
            "Which of these should ship first, A or B?\n\nAll green.",
            true,
        ),
    ] {
        assert_eq!(sb_repo::cleanup::reply_asks(t), w)
    }
}
#[test]
fn work_window() {
    use chrono::{FixedOffset, TimeZone};
    let tz = FixedOffset::east_opt(7200).unwrap();
    let monday = tz.with_ymd_and_hms(2026, 12, 7, 10, 42, 0).unwrap();
    let day = |d| tz.with_ymd_and_hms(2026, 12, d, 0, 0, 0).unwrap();
    for (s, u, f, t) in [
        ("yesterday", "", day(4), day(5)),
        ("Yesterday", "today", day(4), day(8)),
        (
            "monday",
            "",
            tz.with_ymd_and_hms(2026, 11, 30, 0, 0, 0).unwrap(),
            monday,
        ),
        ("fri", "", day(4), monday),
        ("today", "", day(7), monday),
        ("2026-12-03", "2026-12-04", day(3), day(5)),
        (
            "2026-12-06T08:00:00+02:00",
            "",
            tz.with_ymd_and_hms(2026, 12, 6, 8, 0, 0).unwrap(),
            monday,
        ),
    ] {
        assert_eq!(
            sb_repo::work_since::work_window(s, u, monday).unwrap(),
            (f, t)
        );
    }
    let sunday = tz.with_ymd_and_hms(2026, 12, 6, 9, 0, 0).unwrap();
    assert_eq!(
        sb_repo::work_since::work_window("yesterday", "", sunday)
            .unwrap()
            .0,
        day(4)
    );
    for (s, u) in [("lunchtime", ""), ("today", "yesterday")] {
        assert!(sb_repo::work_since::work_window(s, u, monday).is_err());
    }
}
#[test]
fn project_rules() {
    use sb_repo::policy::*;
    use serde_json::json;
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join(".claude/settings.local.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        r#"{"model":"opus","permissions":{"allow":["Read"],"deny":["Bash(rm:*)"]}}"#,
    )
    .unwrap();
    let (a, d) = project_rules(&[
        json!({"type":"addRules","behavior":"allow","rules":[{"toolName":"Bash","ruleContent":"npm test"},{"toolName":"Read"}]}),
        json!({"type":"addDirectories","directories":["/tmp/x"]}),
        json!({"type":"setMode","mode":"acceptEdits"}),
    ]);
    add_project_rules(&path, &a, &d).unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(),"{\n  \"model\": \"opus\",\n  \"permissions\": {\n    \"additionalDirectories\": [\n      \"/tmp/x\"\n    ],\n    \"allow\": [\n      \"Read\",\n      \"Bash(npm test)\"\n    ],\n    \"deny\": [\n      \"Bash(rm:*)\"\n    ]\n  }\n}\n");
}
#[test]
fn shell_edits_in_the_main_checkout_count_unless_another_session_touched_them() {
    let (t, w) = fixture();
    let d = Direct::default();
    let cp = d.checkpoint(&w.repo, &checkpoint_ref("s", 0)).unwrap();
    std::fs::write(t.path().join("repo/answer.txt"), "42").unwrap();
    std::fs::write(t.path().join("repo/ford.txt"), "Ford's own").unwrap();
    let input = WorkIn {
        cwd: w.repo.clone(),
        checkpoints: vec![cp],
        others: vec![[("ford.txt".into(), "x".into())].into()],
        ..Default::default()
    };
    let out = d.work(&input);
    assert_eq!(out.files.len(), 1);
    assert_eq!(out.files[0].path, "answer.txt");
    assert_eq!(out.files[0].status, "uncommitted");
    assert!(!out.merged);
    sh(
        t.path(),
        "cd repo && git add answer.txt && git commit -qm answer",
    );
    assert!(d.work(&input).merged);
}
#[test]
fn a_squash_merged_worktree_branch_reads_as_merged() {
    let (t, w) = fixture();
    let d = Direct::default();
    let cp = d.checkpoint(&w.cwd, &checkpoint_ref("s", 0)).unwrap();
    sh(t.path(),"cd wt && echo Magrathea > course.txt && git add course.txt && git commit -qm course && echo 'Galactic north' > heading.txt && git add heading.txt && git commit -qm heading && cd ../repo && git merge --squash switchboard/x && git commit -qm squash");
    let touched = d.hash_edits(&w.cwd, &["course.txt".into(), "heading.txt".into()]);
    let input = WorkIn {
        cwd: w.cwd.clone(),
        repo: w.repo.clone(),
        worktree: w.worktree.clone(),
        work_branch: w.branch.clone(),
        checkpoints: vec![cp],
        touched,
        ..Default::default()
    };
    assert_eq!(d.leftovers(&w).unwrap(), "");
    assert!(d.work(&input).merged);
    sh(
        t.path(),
        "cd wt && echo 'Galactic south' > heading.txt && git commit -qam south",
    );
    assert!(!d.work(&input).merged);
}
