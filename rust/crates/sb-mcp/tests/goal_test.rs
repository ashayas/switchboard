//! Port of goal_test.go.

mod common;

use common::{args, git, on_wall, settled_dir, test_repo, wall_session};
use sb_core::hub::Hub;
use sb_core::time::GoTime;
use sb_core::traits::{HostState, HostsHub};
use sb_core::types::{Meta, State};
use sb_mcp::hub::{goal_done, goal_done_at, goal_leftovers, goal_sessions, remove_goal, set_goal_done, HubMcp};
use serde_json::json;
use std::any::Any;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

#[test]
fn test_removing_a_goal_takes_its_sessions_off_and_forgets_its_done_state() {
    let td = settled_dir();
    let path = td.path().join("state.json");
    let h = Hub::new(BTreeMap::new(), &path.to_string_lossy());
    let (d1, d2, d3) = (settled_dir(), settled_dir(), settled_dir());
    let arthur = wall_session(&h, Meta { title: "Arthur".into(), cwd: d1.path().to_string_lossy().into(), goal: "Find the Question".into(), parent: "dispatcher".into(), ..Default::default() });
    let ford = wall_session(&h, Meta { title: "Ford".into(), cwd: d2.path().to_string_lossy().into(), goal: "Find the Question".into(), ..Default::default() });
    let zaphod = wall_session(&h, Meta { title: "Zaphod".into(), cwd: d3.path().to_string_lossy().into(), goal: "Steal the Heart of Gold".into(), ..Default::default() });

    set_goal_done(&h, "Find the Question", true, false);
    h.dispatcher.mu.lock().state = State::Working;

    assert_eq!(remove_goal(&h, "Find the Question", true, true), 2);
    assert!(!on_wall(&h, &arthur) && !on_wall(&h, &ford) && on_wall(&h, &zaphod));
    assert!(!goal_done(&h, "Find the Question"));

    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(!saved.contains("Find the Question") && saved.contains(&zaphod.meta().id), "saved: {saved}");
    let reports = h.mu.lock().reports.clone();
    assert!(reports.len() == 1 && reports[0].contains("Find the Question: the user removed the goal"), "reports: {reports:?}");
    assert_eq!(remove_goal(&h, "", true, true), 0);
    assert!(on_wall(&h, &zaphod));
}

#[test]
fn test_removing_a_goal_drops_clean_worktrees_and_keeps_or_deletes_ones_with_work() {
    let (_repo_td, dir) = test_repo();
    let home = settled_dir();
    let state_td = settled_dir();
    let h = Hub::new(BTreeMap::new(), &state_td.path().join("state.json").to_string_lossy());
    let direct = sb_repo::Direct::default();

    let make_session = |title: &str, goal: &str| {
        let added = direct.add_worktree(&dir.to_string_lossy(), &home.path().to_string_lossy(), title, "").unwrap();
        let a = wall_session(
            &h,
            Meta {
                title: title.into(),
                cwd: added.path.clone(),
                repo: direct.root(&dir.to_string_lossy()),
                worktree: added.path.clone(),
                work_branch: added.branch.clone(),
                goal: goal.into(),
                ..Default::default()
            },
        );
        a.meta()
    };
    let gone = |m: &Meta| {
        !Path::new(&m.cwd).exists() && git(&dir, &[], &["branch", "--list", &m.work_branch]).unwrap_or_default().is_empty()
    };

    let clean = make_session("heart-of-gold", "Improbability");
    let dirty = make_session("vogon-poetry", "Improbability");
    std::fs::write(Path::new(&dirty.cwd).join("towel.txt"), "mine").unwrap();
    let left = goal_leftovers(&h, "Improbability");
    assert!(left.len() == 1 && left[0].contains("vogon-poetry"), "leftovers: {left:?}");

    remove_goal(&h, "Improbability", true, true);
    assert!(h.agents().is_empty());
    assert!(gone(&clean) && !gone(&dirty) && std::fs::read_to_string(Path::new(&dirty.cwd).join("towel.txt")).unwrap() == "mine");

    let thrown = make_session("babel-fish", "Pan Galactic");
    std::fs::write(Path::new(&thrown.cwd).join("towel.txt"), "mine").unwrap();
    remove_goal(&h, "Pan Galactic", false, true);
    assert!(gone(&thrown));
}

#[test]
fn test_the_dispatcher_removes_a_goal_or_refuses_all_of_it() {
    let (_repo_td, dir) = test_repo();
    let home = settled_dir();
    let state_td = settled_dir();
    let h = Hub::new(BTreeMap::new(), &state_td.path().join("state.json").to_string_lossy());
    let m = HubMcp::for_hub(&h);
    let direct = sb_repo::Direct::default();

    let added = direct.add_worktree(&dir.to_string_lossy(), &home.path().to_string_lossy(), "slartibartfast", "").unwrap();
    let fjords = wall_session(
        &h,
        Meta {
            title: "Slartibartfast".into(),
            cwd: added.path.clone(),
            repo: direct.root(&dir.to_string_lossy()),
            worktree: added.path.clone(),
            work_branch: added.branch.clone(),
            goal: "Build Earth".into(),
            ..Default::default()
        },
    );
    let trillian_dir = settled_dir();
    let trillian = wall_session(&h, Meta { title: "Trillian".into(), cwd: trillian_dir.path().to_string_lossy().into(), goal: "Build Earth".into(), ..Default::default() });
    trillian.mu.lock().state = State::Working;
    std::fs::write(Path::new(&added.path).join("fjords.txt"), "Norway").unwrap();

    let err = m.call("remove_goal", args(json!({"goal": "Magrathea"}))).unwrap_err();
    assert!(err.contains("no session has the goal"), "unknown goal: {err}");
    assert!(m.call("remove_goal", args(json!({"goal": ""}))).is_err());

    let err = m.call("remove_goal", args(json!({"goal": "Build Earth"}))).unwrap_err();
    assert!(err.contains("Slartibartfast's worktree") && err.contains("1 uncommitted change"), "goal with work: {err}");
    assert!(on_wall(&h, &fjords) && on_wall(&h, &trillian) && trillian.snapshot().state == State::Working);

    std::fs::remove_file(Path::new(&added.path).join("fjords.txt")).unwrap();
    let out = m.call("remove_goal", args(json!({"goal": "Build Earth"}))).unwrap();
    assert_eq!(out, "Removed Build Earth and its 2 sessions.");
    assert!(h.agents().is_empty());
    assert!(!Path::new(&added.path).exists());
    assert!(h.mu.lock().reports.is_empty());
}

#[test]
fn test_reopening_a_goal_clears_when_it_was_done_and_marking_it_again_sets_a_new_time() {
    let td = settled_dir();
    let path = td.path().join("state.json");
    let path_str = path.to_string_lossy().to_string();
    let h = Hub::new(BTreeMap::new(), &path_str);
    let d1 = settled_dir();
    wall_session(&h, Meta { title: "Arthur".into(), cwd: d1.path().to_string_lossy().into(), goal: "Find the Question".into(), ..Default::default() });

    let before = GoTime::now();
    set_goal_done(&h, "Find the Question", true, false);
    let first = goal_done_at(&h, "Find the Question");
    assert!(first.0 >= before.0, "done at {:?}, before {:?}", first, before);
    assert!(!set_goal_done(&h, "Find the Question", true, false));
    assert_eq!(goal_done_at(&h, "Find the Question"), first);

    let reloaded = Hub::new(BTreeMap::new(), &path_str);
    assert_eq!(goal_done_at(&reloaded, "Find the Question"), first);

    set_goal_done(&h, "Find the Question", false, false);
    assert!(goal_done_at(&h, "Find the Question").is_zero());
    assert!(!std::fs::read_to_string(&path).unwrap().contains("doneAt"));

    std::thread::sleep(std::time::Duration::from_millis(2));
    set_goal_done(&h, "Find the Question", true, false);
    assert!(goal_done_at(&h, "Find the Question").0 > first.0);
}

struct OfflineRemote;
impl HostsHub for OfflineRemote {
    fn host_state(&self, name: &str) -> HostState {
        if name.is_empty() {
            HostState::Connected
        } else {
            HostState::Unreachable
        }
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[test]
fn test_the_dispatcher_cannot_remove_a_goal_with_a_session_on_an_unreachable_host() {
    let h = Hub::new(BTreeMap::new(), "");
    h.install_hosts(Arc::new(OfflineRemote));
    let m = HubMcp::for_hub(&h);
    wall_session(&h, Meta { title: "Far".into(), cwd: "/srv/app".into(), host: "gone-box".into(), goal: "Away".into(), ..Default::default() });
    let err = m.call("remove_goal", args(json!({"goal": "Away"}))).unwrap_err();
    assert!(err.contains("unreachable"), "remove_goal unreachable: {err}");
    assert_eq!(goal_sessions(&h, "Away").len(), 1);
}

#[test]
#[ignore = "UI wall layout helper (View::doneGoals) owned by sb-ui"]
fn test_done_goals_sort_newest_first_with_untimed_goals_by_activity_and_unknown_last() {}

#[test]
#[ignore = "UI label helper (agoLabel) owned by sb-ui"]
fn test_done_times_read_as_ago_for_a_week_then_as_a_date() {}

#[test]
#[ignore = "UI chip layout helper (wrapChips) owned by sb-ui"]
fn test_chips_wrap_when_the_next_one_does_not_fit() {}
