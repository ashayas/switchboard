//! Port of counts_test.go: verifying that setDiff, first checkpoint, and toolEnd
//! recompute per-session change counts during a turn.

use parking_lot::Mutex;
use sb_core::traits::{ChangesHost, Driver, DriverFactory};
use sb_core::{Agent, DiffLine, Entry, EntryKind, FileDiff, Hub, Image, Meta, Pending, State};
use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

const DRIVE_PATH: &str = "drive.go";
const DRIVE_BEFORE: &str = "package main\n\nconst Answer = 41\n";
const DRIVE_AFTER: &str = "package main\n\nconst Answer = 42\n";

struct TestChanges {
    counts: Arc<Mutex<HashMap<u64, (i64, i64)>>>,
}

impl TestChanges {
    fn new() -> Arc<Self> {
        Arc::new(Self { counts: Arc::new(Mutex::new(HashMap::new())) })
    }

    fn compute_for(a: &Arc<Agent>) -> (i64, i64) {
        let m = a.snapshot().meta;
        let base = sb_repo::first_checkpoint(&m.checkpoints);
        let direct = sb_repo::Direct::default();
        let diff = if !base.is_empty() {
            direct.raw(&m.cwd, &["diff", "--numstat", base]).unwrap_or_default()
        } else {
            direct.raw(&m.cwd, &["diff", "--numstat", "HEAD"]).unwrap_or_default()
        };
        let mut added = 0i64;
        let mut deleted = 0i64;
        for line in diff.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() >= 3 {
                added += parts[0].parse::<i64>().unwrap_or(0);
                deleted += parts[1].parse::<i64>().unwrap_or(0);
            }
        }
        // Also count untracked files like git status / repo.Work.
        if let Ok(untracked) = direct.git(&m.cwd, &["ls-files", "--others", "--exclude-standard"]) {
            for rel in untracked.lines().filter(|l| !l.is_empty()) {
                if let Ok(body) = std::fs::read_to_string(Path::new(&m.cwd).join(rel)) {
                    added += body.lines().count() as i64;
                }
            }
        }
        (added, deleted)
    }

    fn get(&self, a: &Arc<Agent>) -> Option<(i64, i64)> {
        self.counts.lock().get(&a.uid).copied()
    }
}

impl ChangesHost for TestChanges {
    fn refresh_changes(&self, a: &Arc<Agent>) {
        let c = Self::compute_for(a);
        self.counts.lock().insert(a.uid, c);
    }
    fn changes_soon(&self, a: &Arc<Agent>) {
        let counts = self.counts.clone();
        let a2 = a.clone();
        std::thread::spawn(move || {
            let c = Self::compute_for(&a2);
            counts.lock().insert(a2.uid, c);
        });
    }
    fn forget_changes(&self, a: &Arc<Agent>) {
        self.counts.lock().remove(&a.uid);
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct FailLaunchDriver;
impl Driver for FailLaunchDriver {
    fn launch(&self, _a: &Arc<Agent>) -> anyhow::Result<Arc<sb_core::proc::Proc>> {
        anyhow::bail!("false exited")
    }
    fn send(&self, _a: &Arc<Agent>, _t: &str, _i: &[Image]) -> anyhow::Result<()> {
        Ok(())
    }
    fn interrupt(&self, _a: &Arc<Agent>) {}
    fn answer(&self, _a: &Arc<Agent>, _p: &Arc<Pending>, _al: bool, _alw: bool, _an: &BTreeMap<String, String>, _r: &str) {}
    fn set_mode(&self, _a: &Arc<Agent>, _m: &str) {}
    fn set_effort(&self, _a: &Arc<Agent>, _e: &str) {}
    fn history(&self, _a: &Arc<Agent>) {}
    fn as_any(&self) -> &dyn Any {
        self
    }
}

struct FailFactory;
impl DriverFactory for FailFactory {
    fn driver_for(&self, _provider: &str, _cloud: bool, _demo: bool) -> Arc<dyn Driver> {
        Arc::new(FailLaunchDriver)
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Arthur")
        .env("GIT_AUTHOR_EMAIL", "arthur@example.test")
        .env("GIT_COMMITTER_NAME", "Arthur")
        .env("GIT_COMMITTER_EMAIL", "arthur@example.test")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
}

fn drive_session(title: &str) -> (tempfile::TempDir, Arc<Hub>, Arc<TestChanges>, Arc<Agent>) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init"]);
    std::fs::write(dir.join(DRIVE_PATH), DRIVE_BEFORE).unwrap();
    git(dir, &["add", DRIVE_PATH]);
    git(dir, &["commit", "-m", "init"]);

    let h = Hub::new(BTreeMap::new(), "");
    let ch = TestChanges::new();
    h.install_changes(ch.clone());
    h.install_drivers(Arc::new(FailFactory));
    let a = h
        .new_session(
            Meta { title: title.into(), cwd: dir.to_string_lossy().into(), mode: "default".into(), ..Default::default() },
            false,
        )
        .unwrap();
    // Apply initial edit (DRIVE_BEFORE -> DRIVE_AFTER: +1 -1).
    std::fs::write(dir.join(DRIVE_PATH), DRIVE_AFTER).unwrap();
    (tmp, h, ch, a)
}

fn wait_counts(ch: &TestChanges, a: &Arc<Agent>, added: i64, deleted: i64) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if ch.get(a) == Some((added, deleted)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("counts never became +{added} -{deleted}: got {:?}", ch.get(a));
}

#[test]
fn counts_update_while_the_turn_is_still_editing() {
    let (tmp, _h, ch, zaphod) = drive_session("Zaphod");
    let diff = vec![FileDiff {
        path: tmp.path().join(DRIVE_PATH).to_string_lossy().into(),
        changed: vec![
            DiffLine { kind: b'-', text: "const Answer = 41".into(), ..Default::default() },
            DiffLine { kind: b'+', text: "const Answer = 42".into(), ..Default::default() },
        ],
        ..Default::default()
    }];
    {
        let mut i = zaphod.mu.lock();
        i.state = State::Working;
        i.tool_idx.insert("towel".into(), 0);
        i.entries.push(Entry { kind: EntryKind::Tool, tool: "Edit".into(), ..Default::default() });
        i.set_diff(&zaphod, "towel", diff.clone());
    }
    wait_counts(&ch, &zaphod, 1, 1);

    std::fs::write(tmp.path().join(DRIVE_PATH), format!("{DRIVE_AFTER}\nvar Towel = 42\n")).unwrap();
    {
        let mut i = zaphod.mu.lock();
        i.set_diff(&zaphod, "towel", diff);
    }
    wait_counts(&ch, &zaphod, 3, 1);
}

#[test]
fn the_first_checkpoint_recomputes_the_counts() {
    let (tmp, _h, ch, zaphod) = drive_session("Zaphod");
    zaphod.mu.lock().meta.checkpoints.clear();
    std::fs::write(tmp.path().join(DRIVE_PATH), DRIVE_BEFORE).unwrap();
    ch.refresh_changes(&zaphod);

    // Send takes the first checkpoint (at DRIVE_BEFORE) and refreshes counts -> +0 -0.
    zaphod.send("Don't Panic.");
    let base = zaphod.snapshot().meta.checkpoints;
    assert!(base.len() == 1 && !base[0].is_empty(), "no checkpoint: {base:?}");
    wait_counts(&ch, &zaphod, 0, 0);
}

#[test]
fn a_bash_command_that_writes_files_updates_the_counts_before_the_turn_ends() {
    let (tmp, _h, ch, zaphod) = drive_session("Zaphod");
    ch.refresh_changes(&zaphod);
    zaphod.mu.lock().state = State::Working;

    {
        let mut i = zaphod.mu.lock();
        i.tool_start(&zaphod, "towel", "Bash", "cat > towel.txt <<EOF", "Run");
    }
    std::fs::write(tmp.path().join("towel.txt"), "one\ntwo\nthree\n").unwrap();
    {
        let mut i = zaphod.mu.lock();
        assert!(i.tool_end(&zaphod, "towel", "", false));
    }
    wait_counts(&ch, &zaphod, 4, 1);
}

#[test]
fn a_subagent_edit_updates_the_counts_before_its_task_ends() {
    let (tmp, _h, ch, zaphod) = drive_session("Zaphod");
    ch.refresh_changes(&zaphod);
    zaphod.mu.lock().state = State::Working;

    {
        let mut i = zaphod.mu.lock();
        i.tool_start(&zaphod, "babel", "Agent", "fish", "Read");
    }
    std::fs::write(tmp.path().join("fish.txt"), "babel\n").unwrap();
    {
        let mut i = zaphod.mu.lock();
        i.tool_start(&zaphod, "sub", "Write", "fish.txt", "Edit");
        assert!(i.tool_end(&zaphod, "sub", "", false));
    }
    wait_counts(&ch, &zaphod, 2, 1);
}
