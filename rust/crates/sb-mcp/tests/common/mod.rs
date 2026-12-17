#![allow(dead_code)]

use parking_lot::Mutex;
use sb_core::agent::{new_id, Agent, Snapshot};
use sb_core::hub::Hub;
use sb_core::proc::Proc;
use sb_core::time::GoTime;
use sb_core::traits::Driver;
use sb_core::types::{Entry, EntryKind, Meta, Pending, Question, QuestionOption, State, Sub};
use sb_mcp::hub::HubMcp;
use serde_json::{json, Map, Value};
use std::any::Any;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn args(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

pub fn wall_session(h: &Arc<Hub>, mut m: Meta) -> Arc<Agent> {
    if m.id.is_empty() {
        m.id = new_id();
    }
    let a = Agent::new(Arc::downgrade(h), m);
    h.mu.lock().agents.push(a.clone());
    a
}

pub fn on_wall(h: &Arc<Hub>, a: &Arc<Agent>) -> bool {
    h.agents().iter().any(|x| Arc::ptr_eq(x, a))
}

pub fn settled_dir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

pub fn git(dir: &Path, env: &[(&str, &str)], args: &[&str]) -> Result<String, String> {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn test_repo() -> (tempfile::TempDir, PathBuf) {
    let td = tempfile::tempdir().unwrap();
    let dir = td.path().to_path_buf();
    let env = [
        ("GIT_AUTHOR_NAME", "Arthur Dent"),
        ("GIT_AUTHOR_EMAIL", "arthur@example.example"),
        ("GIT_COMMITTER_NAME", "Arthur Dent"),
        ("GIT_COMMITTER_EMAIL", "arthur@example.example"),
    ];
    git(&dir, &env, &["init", "-q", "-b", "main"]).unwrap();
    std::fs::create_dir_all(dir.join("magrathea")).unwrap();
    std::fs::write(dir.join("magrathea/a.txt"), "hello\n").unwrap();
    git(&dir, &env, &["add", "."]).unwrap();
    git(&dir, &env, &["commit", "-q", "-m", "init"]).unwrap();
    (td, dir)
}

pub fn commit_all(dir: &Path, paths: &[&str]) {
    let env = [
        ("GIT_AUTHOR_NAME", "Arthur Dent"),
        ("GIT_AUTHOR_EMAIL", "arthur@example.example"),
        ("GIT_COMMITTER_NAME", "Arthur Dent"),
        ("GIT_COMMITTER_EMAIL", "arthur@example.example"),
    ];
    let mut add = vec!["add", "--"];
    add.extend_from_slice(paths);
    git(dir, &env, &add).unwrap();
    git(dir, &env, &["commit", "-q", "-m", "So long, and thanks for all the fish"]).unwrap();
}

pub fn rpc(m: &HubMcp, path: &str, method: &str, params: Value) -> Value {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
    let r = m.serve("POST", path, body.as_bytes());
    if r.status != 200 {
        return json!({"status": r.status});
    }
    r.json()
}

pub fn tool_names(r: &Value) -> Vec<String> {
    r["result"]["tools"]
        .as_array()
        .map(|a| a.iter().filter_map(|t| t["name"].as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

#[derive(Default)]
pub struct StubDriver {
    pub sent: Mutex<Vec<String>>,
    pub answers: Mutex<Vec<String>>,
    pub interrupts: AtomicUsize,
}

impl StubDriver {
    pub fn delivered(&self) -> Vec<String> {
        self.sent.lock().clone()
    }
    pub fn answered(&self) -> Vec<String> {
        self.answers.lock().clone()
    }
    pub fn interrupt_count(&self) -> usize {
        self.interrupts.load(Ordering::SeqCst)
    }
}

impl Driver for StubDriver {
    fn launch(&self, _a: &Arc<Agent>) -> anyhow::Result<Arc<Proc>> {
        anyhow::bail!("stub launch")
    }
    fn send(&self, _a: &Arc<Agent>, text: &str, _imgs: &[sb_core::types::Image]) -> anyhow::Result<()> {
        self.sent.lock().push(text.to_string());
        Ok(())
    }
    fn interrupt(&self, a: &Arc<Agent>) {
        self.interrupts.fetch_add(1, Ordering::SeqCst);
        // Simulate interrupted turn finishing and flushing queued messages (Go stubDriver).
        if let Some(h) = a.hub() {
            end_turn(&h, a);
        }
    }
    fn answer(
        &self,
        _a: &Arc<Agent>,
        _p: &Arc<Pending>,
        allow: bool,
        _always: bool,
        answers: &BTreeMap<String, String>,
        reason: &str,
    ) {
        let entry = if allow {
            if answers.is_empty() {
                "allow".to_string()
            } else {
                format!("allow:{answers:?}")
            }
        } else {
            format!("deny:{reason}")
        };
        self.answers.lock().push(entry);
    }
    fn set_mode(&self, _a: &Arc<Agent>, _mode: &str) {}
    fn set_effort(&self, _a: &Arc<Agent>, _effort: &str) {}
    fn history(&self, _a: &Arc<Agent>) {}
    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub fn named_stub(title: &str) -> (tempfile::TempDir, Arc<Hub>, Arc<Agent>, Arc<StubDriver>) {
    let td = settled_dir();
    let h = Hub::new(BTreeMap::new(), "");
    let a = wall_session(&h, Meta { title: title.into(), cwd: td.path().to_string_lossy().into(), ..Default::default() });
    let d = Arc::new(StubDriver::default());
    a.set_driver(d.clone());
    (td, h, a, d)
}

pub fn end_turn(h: &Arc<Hub>, a: &Arc<Agent>) {
    let report = {
        let mut i = a.mu.lock();
        i.state = if i.has_background() { State::Background } else { State::Done };
        i.activity.clear();
        i.settle();
        let parent = i.meta.parent.clone();
        let title = i.meta.title.clone();
        let by = i.meta.turn_by.clone();
        if sb_core::agent::reports_to_dispatcher(&parent) {
            Some(format!("{title} finished its turn{}", sb_core::agent::turn_by_report(&by)))
        } else {
            None
        }
    };
    a.changed();
    if let Some(r) = report {
        sb_mcp::hub::deliver_message(h, &h.dispatcher, &r, "switchboard");
    }
    sb_mcp::hub::flush_queued(h, a);
}

pub fn wait_for<F>(a: &Arc<Agent>, what: &str, mut pred: F) -> Snapshot
where
    F: FnMut(&Snapshot) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let s = a.snapshot();
        if pred(&s) {
            return s;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub fn want_delivered(a: &Arc<Agent>, d: &StubDriver, want: &[&str]) {
    let want_vec: Vec<String> = want.iter().map(|s| s.to_string()).collect();
    wait_for(a, "delivered messages", |_| d.delivered() == want_vec);
}

pub fn ask_towel(a: &Arc<Agent>) {
    let qs = vec![Question {
        question: "Which towel should Arthur pack?".into(),
        header: "Towel".into(),
        multi_select: true,
        options: vec![
            QuestionOption { label: "Beach towel".into(), description: "Big enough to lie on".into() },
            QuestionOption { label: "Bath towel".into(), description: "Absorbent".into() },
        ],
    }];
    a.event(|i| {
        i.add_entry(Entry {
            id: "toolu_towel".into(),
            kind: EntryKind::Tool,
            tool: "AskUserQuestion".into(),
            questions: qs.clone(),
            ..Default::default()
        });
        i.pending.push(Arc::new(Pending {
            req_id: "req_towel".into(),
            tool: "AskUserQuestion".into(),
            questions: qs,
            ..Default::default()
        }));
        true
    });
}

pub fn ask_bash(a: &Arc<Agent>, req_id: &str, cmd: &str) {
    a.event(|i| {
        i.add_entry(Entry {
            id: format!("toolu_{req_id}"),
            kind: EntryKind::Tool,
            tool: "Bash".into(),
            text: cmd.into(),
            ..Default::default()
        });
        i.pending.push(Arc::new(Pending {
            req_id: req_id.into(),
            tool: "Bash".into(),
            summary: cmd.into(),
            ..Default::default()
        }));
        true
    });
}

pub fn add_bg_sub(a: &Arc<Agent>, id: &str, desc: &str) {
    a.event(|i| {
        i.subs.insert(
            id.into(),
            Sub {
                id: id.into(),
                kind: "agent".into(),
                desc: desc.into(),
                start: GoTime::now(),
                bg: true,
                ..Default::default()
            },
        );
        true
    });
}

pub struct UiWorld {
    pub _td: tempfile::TempDir,
    pub h: Arc<Hub>,
    pub arthur: Arc<Agent>,
    pub ford: Arc<Agent>,
    pub zaphod: Arc<Agent>,
    pub trillian: Arc<Agent>,
    pub marvin: Arc<Agent>,
}

pub fn ui_tools_fixture() -> (UiWorld, Arc<HubMcp>) {
    let td = settled_dir();
    let path = td.path().join("state.json");
    let h = Hub::new(BTreeMap::new(), &path.to_string_lossy());
    let arthur = wall_session(&h, Meta { title: "Arthur Dent".into(), provider: "claude".into(), cwd: "/earth".into(), goal: "Find the Question".into(), ..Default::default() });
    {
        let mut i = arthur.mu.lock();
        i.state = State::NeedsYou;
        i.cost = 4.2;
        i.pending.push(Arc::new(Pending { req_id: "tea".into(), tool: "Bash".into(), summary: "make tea".into(), ..Default::default() }));
    }
    let ford = wall_session(&h, Meta { title: "Ford Prefect".into(), provider: "codex".into(), cwd: "/betelgeuse".into(), goal: "Find the Question".into(), ..Default::default() });
    {
        let mut i = ford.mu.lock();
        i.state = State::Working;
        i.cost = 0.5;
        i.activity = "Thinking".into();
    }
    let zaphod = wall_session(&h, Meta { title: "Zaphod Beeblebrox".into(), provider: "gemini".into(), cwd: "/heart-of-gold".into(), ..Default::default() });
    {
        let mut i = zaphod.mu.lock();
        i.state = State::Working;
        i.cost = 12.0;
        i.activity = "Read improbability.go".into();
    }
    let trillian = wall_session(&h, Meta { title: "Trillian".into(), provider: "claude".into(), cwd: "/heart-of-gold".into(), ..Default::default() });
    trillian.mu.lock().state = State::Done;
    let marvin = wall_session(&h, Meta { title: "Marvin".into(), provider: "claude".into(), cwd: "/heart-of-gold".into(), ..Default::default() });
    {
        let mut i = marvin.mu.lock();
        i.state = State::Failed;
        i.err = "Brain the size of a planet".into();
    }
    let mcp = HubMcp::for_hub(&h);
    (UiWorld { _td: td, h, arthur, ford, zaphod, trillian, marvin }, mcp)
}

pub fn ui_named(name: &str) -> String {
    json!({"name": name, "slots": {"header": {"type": "label", "text": "Don't Panic: {{totals.need}} need you"}}}).to_string()
}

pub const UI_HEART_OF_GOLD: &str = r#"{
  "name": "Heart of Gold",
  "slots": {
    "board": {"type": "vstack", "props": {"gap": 12, "pad": 24}, "kids": [
      {"type": "sb.inbox"},
      {"type": "grid", "props": {"columns": 4, "gap": 10}, "each": "groups.work", "as": "w",
       "kids": [{"type": "sb.tile", "props": {"session": "{{w.id}}"}}]}
    ]},
    "railRow": {"type": "hstack", "props": {"gap": 6, "align": "center"},
      "onClick": {"action": "open_session", "session": "{{s.id}}"},
      "kids": [
        {"type": "sb.stateDot", "props": {"session": "{{s.id}}"}},
        {"type": "label", "text": "{{s.title}}", "props": {"color": "$ink"}},
        {"type": "label", "if": "s.cost > 1", "text": "${{s.cost}}", "props": {"color": "$inkFaint"}}
      ]}
  }
}"#;

pub const DEMO_INTERFACE: &str = r#"{"name": "Focus", "slots": {
  "header": {"type": "hstack", "props": {"gap": 18, "pad": 12, "align": "center"}, "kids": [
    {"type": "label", "text": "FOCUS", "props": {"mono": true, "weight": 700, "fontSize": 15, "color": "$accent"}},
    {"type": "label", "text": "{{totals.need}} Needs you", "props": {"color": "$stNeed", "fontSize": 14}},
    {"type": "label", "text": "{{totals.work}} in flight", "props": {"color": "$stWork", "fontSize": 14}},
    {"type": "label", "text": "{{totals.done}} done", "props": {"color": "$inkDim", "fontSize": 14}},
    {"type": "label", "if": "totals.spentKnown && !totals.spentPartial", "text": "${{totals.spent}} spent", "props": {"mono": true, "color": "$inkFaint", "fontSize": 13}},
    {"type": "label", "if": "totals.spentPartial", "text": "${{totals.spent}}+ spent", "props": {"mono": true, "color": "$inkFaint", "fontSize": 13}},
    {"type": "panel", "props": {"fill": 1}},
    {"type": "sb.limits"}
  ]},
  "board": {"type": "vstack", "props": {"gap": 10, "pad": 22, "align": "stretch"}, "kids": [
    {"type": "sb.goals"},
    {"type": "sb.inbox"},
    {"type": "label", "text": "GOALS", "props": {"fontSize": 11, "weight": 700, "color": "$inkDim"}},
    {"type": "panel", "each": "goals", "as": "g", "if": "!g.done", "props": {"height": 44, "bg": "$panel", "radius": 6},
      "onClick": {"action": "filter_goal", "goal": "{{g.name}}"}, "kids": [
      {"type": "hstack", "props": {"anchor": "fill", "gap": 14, "align": "center", "pad": 12}, "kids": [
        {"type": "label", "text": "{{g.name}}", "props": {"weight": 700, "color": "$accent", "fontSize": 13}},
        {"type": "hstack", "each": "g.sessions", "as": "s", "props": {"gap": 6, "align": "center"}, "kids": [
          {"type": "sb.stateDot", "props": {"session": "{{s.id}}", "width": 14, "height": 14}},
          {"type": "label", "text": "{{s.title}}", "props": {"mono": true, "color": "$inkDim", "fontSize": 13}}
        ]}
      ]}
    ]},
    {"type": "label", "text": "IN FLIGHT", "props": {"fontSize": 11, "weight": 700, "color": "$inkDim"}},
    {"type": "grid", "props": {"columns": 2, "gap": 8}, "kids": [
      {"type": "panel", "each": "groups.work", "as": "s", "props": {"height": 92, "bg": "$panel", "radius": 6},
        "onClick": {"action": "open_session", "session": "{{s.id}}"}, "kids": [
        {"type": "vstack", "props": {"anchor": "fill", "gap": 8, "align": "stretch", "pad": 12}, "kids": [
          {"type": "hstack", "props": {"gap": 8, "align": "center"}, "kids": [
            {"type": "sb.stateDot", "props": {"session": "{{s.id}}", "width": 14, "height": 14}},
            {"type": "label", "text": "{{s.title}}", "props": {"mono": true, "weight": 700, "fontSize": 13}},
            {"type": "label", "text": "{{s.activity}}", "props": {"color": "$inkDim", "fontSize": 13}},
            {"type": "panel", "props": {"fill": 1}},
            {"type": "label", "text": "${{s.cost}}", "props": {"mono": true, "color": "$inkFaint", "fontSize": 12}}
          ]},
          {"type": "sb.activity", "props": {"session": "{{s.id}}", "height": 22}},
          {"type": "label", "text": "{{s.branch}}", "props": {"mono": true, "color": "$inkFaint", "fontSize": 11}}
        ]}
      ]}
    ]},
    {"type": "label", "text": "STRANDED", "props": {"fontSize": 11, "weight": 700, "color": "$inkDim"}},
    {"type": "panel", "each": "groups.fail", "as": "s", "props": {"height": 44, "border": "$stFail", "borderWidth": 1, "radius": 6},
      "onClick": {"action": "open_session", "session": "{{s.id}}"}, "kids": [
      {"type": "hstack", "props": {"anchor": "fill", "gap": 10, "align": "center", "pad": 12}, "kids": [
        {"type": "sb.stateDot", "props": {"session": "{{s.id}}", "width": 14, "height": 14}},
        {"type": "label", "text": "{{s.title}}", "props": {"mono": true, "weight": 700, "color": "$stFail", "fontSize": 13}},
        {"type": "label", "text": "{{s.branch}}", "props": {"mono": true, "color": "$inkDim", "fontSize": 13}}
      ]}
    ]}
  ]}
}}"#;
