//! Ports of relaunch_test.go, state_words_test.go, perms_unix_test.go,
//! datadir_linux_test.go, names_test.go, origin_test.go, plus tests for
//! Hub::update_settings / Hub::use_ui, stage.rs, notify.rs, and sessionload.rs.

use parking_lot::Mutex;
use sb_core::agent::{message_origin, Agent};
use sb_core::hub::{insert_mention, mention_token, rank_files, relaunch_args, worktree_home};
use sb_core::stage::{can_stage, join_on, plural, rel_on, staged_text};
use sb_core::traits::{ScriptHost, ViewSink};
use sb_core::{state_matches, Hub, Meta, Queued, State};
use serde_json::Value;
use std::any::Any;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

// ---------------------------------------------------------------- relaunch_test.go

#[test]
fn relaunch_link() {
    let args: Vec<String> = vec![
        "-claude".into(),
        "/opt/deep-thought".into(),
        "switchboard://install?name=marvin".into(),
    ];
    assert_eq!(relaunch_args(&args), vec!["-claude", "/opt/deep-thought"]);
}

// ---------------------------------------------------------------- state_words_test.go

#[test]
fn the_state_filter_takes_the_new_words_and_the_old_ones() {
    let h = Hub::new(BTreeMap::new(), "");
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().to_string_lossy().to_string();

    let mk = |title: &str, st: State| {
        let a = h
            .new_session(Meta { title: title.into(), cwd: cwd.clone(), mode: "default".into(), ..Default::default() }, false)
            .unwrap();
        a.mu.lock().state = st;
        a
    };
    mk("Arthur", State::Done);
    mk("Marvin", State::Ended);
    mk("Ford", State::Background);
    mk("Zaphod", State::NeedsYou);

    for (state, want) in [
        ("Done", "Arthur"),
        ("done", "Arthur"),
        ("Ready", "Arthur"),
        ("Ended", "Marvin"),
        ("Stopped", "Marvin"),
        ("stopped", "Marvin"),
        ("Background work", "Ford"),
        ("Background", "Ford"),
        ("Needs you", "Zaphod"),
    ] {
        let got: Vec<String> = h
            .agents()
            .into_iter()
            .filter(|a| state_matches(a.snapshot().state, state))
            .map(|a| a.snapshot().meta.title)
            .collect();
        assert_eq!(got, vec![want], "state {state:?} listed {got:?}, want {want}");
    }

    let words: Vec<String> = h.agents().into_iter().map(|a| a.snapshot().state.to_string()).collect();
    for word in ["Done", "Ended", "Background work", "Needs you"] {
        assert!(words.iter().any(|w| w == word), "missing state word {word:?} in {words:?}");
    }
}

// ---------------------------------------------------------------- perms_unix_test.go

#[cfg(unix)]
fn file_mode(p: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
#[test]
fn state_is_private_and_an_old_world_readable_state_is_fixed_on_start() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("switchboard");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = dir.join("state.json");
    std::fs::write(&path, r#"{"settings":{"lastCwd":"/heart-of-gold"}}"#).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

    let h = Hub::new(BTreeMap::new(), path.to_str().unwrap());
    assert_eq!(file_mode(&dir), 0o700, "state dir after start");
    assert_eq!(file_mode(&path), 0o600, "state.json after start");
    h.save();
    assert_eq!(file_mode(&path), 0o600, "state.json after save");
}

#[cfg(unix)]
#[test]
fn a_new_state_dir_is_private() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("magrathea");
    let path = dir.join("state.json");
    Hub::new(BTreeMap::new(), path.to_str().unwrap()).save();
    assert_eq!(file_mode(&dir), 0o700);
    assert_eq!(file_mode(&path), 0o600);
}

// ---------------------------------------------------------------- datadir_linux_test.go

#[cfg(target_os = "linux")]
#[test]
fn linux_worktrees_live_in_the_xdg_data_directory() {
    let prev_home = std::env::var_os("HOME");
    let prev_xdg = std::env::var_os("XDG_DATA_HOME");
    std::env::set_var("HOME", "/home/arthur");
    std::env::remove_var("XDG_DATA_HOME");
    assert_eq!(worktree_home(None, ""), "/home/arthur/.local/share/switchboard/worktrees");
    std::env::set_var("XDG_DATA_HOME", "/srv/heart-of-gold");
    assert_eq!(worktree_home(None, ""), "/srv/heart-of-gold/switchboard/worktrees");
    std::env::set_var("XDG_DATA_HOME", "relative/magrathea");
    assert_eq!(worktree_home(None, ""), "/home/arthur/.local/share/switchboard/worktrees");
    match prev_home {
        Some(v) => std::env::set_var("HOME", v),
        None => std::env::remove_var("HOME"),
    }
    match prev_xdg {
        Some(v) => std::env::set_var("XDG_DATA_HOME", v),
        None => std::env::remove_var("XDG_DATA_HOME"),
    }
}

#[cfg(not(target_os = "linux"))]
#[test]
fn local_worktrees_live_in_data_directory() {
    let got = worktree_home(None, "");
    assert!(got.ends_with("/switchboard/worktrees"), "got {got:?}");
}

// ---------------------------------------------------------------- names_test.go

#[test]
fn picking_a_file_replaces_only_the_mention_at_the_caret() {
    let files: Vec<String> = vec![
        "docs/towel.md".into(),
        "web/src/Towel.tsx".into(),
        "web/src/app.tsx".into(),
        "README.md".into(),
    ];
    let got = rank_files(&files, "tow", 8);
    assert!(got.len() == 2 && got[0] == "docs/towel.md", "ranked {got:?}");

    let value = "look at @Tow and fix it";
    let caret = "look at @Tow".chars().count() as isize;
    assert_eq!(
        insert_mention(value, caret, "web/src/Towel.tsx"),
        "look at @web/src/Towel.tsx and fix it"
    );
    assert!(mention_token("mail arthur@example.example", -1).is_none(), "an email address is not a mention");
}

// ---------------------------------------------------------------- origin_test.go

#[test]
fn message_origin_tracks_only_what_the_text_cannot_show() {
    let a = Agent::detached(Meta {
        parent: "dispatcher".into(),
        brief: "Find the towel.".into(),
        ..Default::default()
    });
    {
        let mut i = a.mu.lock();
        i.note_origins(&[Queued { text: "Find the towel.".into(), from: "dispatcher".into(), ..Default::default() }], "Find the towel.");
        i.note_origins(&[Queued { text: "Check the pockets.".into(), from: "dispatcher".into(), ..Default::default() }], "Check the pockets.");
        i.note_origins(
            &[Queued { text: "Mostly harmless.".into(), ..Default::default() }],
            "[switchboard] Files restored.\n\nMostly harmless.",
        );
        i.note_origins(
            &[
                Queued { text: "Don't panic.".into(), from: "dispatcher".into(), ..Default::default() },
                Queued { text: "Bring a towel.".into(), from: "dispatcher".into(), ..Default::default() },
            ],
            "Don't panic.\n\nBring a towel.",
        );
    }
    let m = a.meta();
    assert_eq!(m.origins.len(), 5, "stored {:?}, want only what the text cannot show", m.origins);
    for (text, want) in [
        ("Find the towel.", "dispatcher"),
        ("Check the pockets.", "dispatcher"),
        ("Don't panic.\n\nBring a towel.", "dispatcher"),
        ("[switchboard] Files restored.\n\nMostly harmless.", "user"),
        ("[switchboard] Deep Thought finished its turn.", "switchboard"),
        ("Mostly harmless.", ""),
    ] {
        assert_eq!(message_origin(&m, text), want, "messageOrigin({text:?})");
    }
}

// ---------------------------------------------------------------- settings / update_settings / use_ui

struct SettingsView {
    changed: AtomicUsize,
    native: bool,
    notified: Mutex<Vec<(String, String)>>,
}

impl ViewSink for SettingsView {
    fn settings_changed(&self) {
        self.changed.fetch_add(1, Ordering::SeqCst);
    }
    fn is_native(&self) -> bool {
        self.native
    }
    fn notify_if_unfocused(&self, title: &str, body: &str) {
        self.notified.lock().push((title.into(), body.into()));
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[test]
fn update_settings_and_use_ui_save_notify_and_end_skipped_ui() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("state.json").to_string_lossy().to_string();
    let h = Hub::new(BTreeMap::new(), &path);
    let view = Arc::new(SettingsView { changed: AtomicUsize::new(0), native: true, notified: Mutex::new(Vec::new()) });
    h.attach(view.clone());

    let ui_val: Value = serde_json::from_str(r#"{"name":"Compact"}"#).unwrap();
    h.update_settings(|s| {
        s.interfaces.insert("Compact".into(), ui_val.clone());
        s.interface = "Compact".into();
        s.dispatcher_host = "missing-host".into();
    });
    // fixDispatcherPlace cleared the nonexistent dispatcher_host.
    assert!(h.settings().dispatcher_host.is_empty());
    assert_eq!(view.changed.load(Ordering::SeqCst), 1);

    // Booting with skip=true suppresses the saved UI for this run.
    let h2 = Hub::new(BTreeMap::new(), &path);
    h2.boot_ui(true);
    assert_eq!(h2.active_ui().0, "");
    // Calling use_ui ends the skipped run and makes the chosen interface active immediately.
    h2.use_ui(|s| {
        s.interface = "Compact".into();
    });
    assert_eq!(h2.active_ui().0, "Compact");
}

// ---------------------------------------------------------------- stage.rs & notify.rs & sessionload.rs

#[test]
fn stage_helpers_and_text_match_go() {
    assert_eq!(plural(1, "change"), "1 change");
    assert_eq!(plural(2, "file"), "2 files");
    assert_eq!(join_on("", "/a/b", "c/d"), "/a/b/c/d");
    assert_eq!(join_on("box", "/a/b", "/x/y"), "/x/y");
    assert_eq!(rel_on("", "/a/b", "/a/b/c/d"), Some("c/d".into()));
    assert_eq!(rel_on("", "/a/b", "/x/y"), None);
    assert_eq!(rel_on("box", "/a/b", "/a/b/c"), Some("c".into()));

    let mut m = Meta { repo: "/r".into(), ..Default::default() };
    assert!(can_stage(&m));
    m.worktree = "/w".into();
    assert!(!can_stage(&m));

    assert!(staged_text("Ford", &sb_repo::StageOut::default()).contains("saw no edits by Ford"));
    assert!(staged_text("Ford", &sb_repo::StageOut { edited: true, staged: 1, ..Default::default() }).contains("1 change by Ford is already staged."));
    assert!(staged_text("Ford", &sb_repo::StageOut { edited: true, committed: true, ..Default::default() }).contains("already committed."));
    assert!(staged_text("Ford", &sb_repo::StageOut { edited: true, files: 2, hunks: 3, ..Default::default() }).contains("Staged 3 changes in 2 files from Ford."));
}

struct FilterScript {
    allow: AtomicBool,
}
impl ScriptHost for FilterScript {
    fn notify_filter(&self, _event: &str, _a: Option<&Arc<Agent>>, title: &str, body: &str) -> (String, String, bool) {
        (format!("[ok] {title}"), body.to_string(), self.allow.load(Ordering::SeqCst))
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[test]
fn notify_os_respects_settings_and_script_filter() {
    let h = Hub::new(BTreeMap::new(), "");
    let view = Arc::new(SettingsView { changed: AtomicUsize::new(0), native: true, notified: Mutex::new(Vec::new()) });
    h.attach(view.clone());
    let script = Arc::new(FilterScript { allow: AtomicBool::new(true) });
    h.install_scripts(script.clone());

    let a = h.new_session(Meta { title: "Marvin".into(), cwd: "/tmp".into(), mode: "default".into(), ..Default::default() }, false).unwrap();
    h.notify_os("done", &a, "Done");
    if sb_core::notify::HAS_NOTIFICATIONS {
        assert_eq!(view.notified.lock().as_slice(), &[("[ok] Marvin".into(), "Done".into())]);
    }
    // Disabled via notifyOff.
    h.update_settings(|s| s.notify_off.push("done".into()));
    view.notified.lock().clear();
    h.notify_os("done", &a, "Done");
    assert!(view.notified.lock().is_empty());

    // Filtered out by script.
    h.update_settings(|s| s.notify_off.clear());
    script.allow.store(false, Ordering::SeqCst);
    h.notify_os("done", &a, "Done");
    assert!(view.notified.lock().is_empty());
}

#[test]
fn load_report_for_local_machine_formats_status() {
    let h = Hub::new(BTreeMap::new(), "");
    let report = h.load_report_for("").unwrap();
    assert!(report.starts_with("The machine: "), "report={report:?}");
    assert!(report.contains("No session has a running process."), "report={report:?}");
}
