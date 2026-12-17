//! Ports of `scripts_test.go` (same names in snake_case, same assertions) plus
//! tests for scripts_act, scripts_more, scripts_read, scripts_repo,
//! scripts_slots and script_tools, against a mock [`ScriptHub`].

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use sb_core::traits::AgentRef;
use sb_core::{Agent, Meta, Settings, State};
use sb_lisp::{pr, Value};
use serde_json::{json, Map as JsonMap, Value as Json};

use crate::convert::{kw, map_of};
use crate::defs::*;
use crate::env::{RepoScope, RepoScript};
use crate::host::{ScriptCall, ScriptHost};
use crate::interfaces::{ScriptHub, ScriptView, ViewInfo};
use crate::repo::{hello_script, next_script_name, SCRIPT_STARTERS};
use crate::start::StartReq;

// ---------------------------------------------------------------- mocks

#[derive(Default)]
struct MockView {
    toasts: Mutex<Vec<String>>,
    acts: Mutex<Vec<sb_uiscript::Action>>,
    changed: Mutex<usize>,
    agent_changed: Mutex<Vec<String>>,
    target: Mutex<Option<AgentRef>>,
}

impl ScriptView for MockView {
    fn is_native(&self) -> bool {
        true
    }
    fn toast(&self, text: &str) {
        self.toasts.lock().push(text.to_string());
    }
    fn target(&self) -> Option<AgentRef> {
        self.target.lock().clone()
    }
    fn view_info(&self) -> Option<ViewInfo> {
        Some(ViewInfo { columns: 3, goal: "42".into(), selected: "s1".into(), ..Default::default() })
    }
    fn ui_do(&self, act: sb_uiscript::Action) {
        self.acts.lock().push(act);
    }
    fn scripts_changed(&self) {
        *self.changed.lock() += 1;
    }
    fn agent_changed(&self, a: &AgentRef) {
        self.agent_changed.lock().push(a.meta().id);
    }
}

#[derive(Default)]
struct MockHub {
    agents: Mutex<Vec<AgentRef>>,
    archived: Mutex<Vec<AgentRef>>,
    settings: Mutex<Settings>,
    boot: Mutex<(bool, i64)>,
    view: Arc<MockView>,
    calls: Mutex<Vec<String>>,
    repo_files: Mutex<HashMap<String, Option<String>>>,
    roots: Mutex<HashMap<String, String>>,
    ask: Mutex<Option<bool>>,
    asked: Mutex<Vec<String>>,
    started: Mutex<Option<AgentRef>>,
    goals_done: Mutex<Vec<String>>,
    dispatcher: Mutex<Option<AgentRef>>,
}

impl MockHub {
    fn call(&self, s: String) {
        self.calls.lock().push(s);
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().clone()
    }
    fn add(&self, a: &AgentRef) {
        self.agents.lock().push(a.clone());
    }
}

impl ScriptHub for MockHub {
    fn agents(&self) -> Vec<AgentRef> {
        self.agents.lock().clone()
    }
    fn archived(&self) -> Vec<AgentRef> {
        self.archived.lock().clone()
    }
    fn settings(&self) -> Settings {
        self.settings.lock().clone()
    }
    fn dispatcher(&self) -> Option<AgentRef> {
        self.dispatcher.lock().clone()
    }
    fn goal_done(&self, goal: &str) -> bool {
        self.goals_done.lock().iter().any(|g| g == goal)
    }
    fn host_state(&self, _: &str) -> String {
        "offline".into()
    }
    fn repo_root(&self, host: &str, folder: &str) -> String {
        self.roots.lock().get(&format!("{host}|{folder}")).cloned().unwrap_or_default()
    }
    fn read_repo_file(&self, host: &str, root: &str, name: &str, _: usize) -> Result<Option<Vec<u8>>, String> {
        match self.repo_files.lock().get(&format!("{host}|{root}|{name}")) {
            Some(Some(t)) => Ok(Some(t.clone().into_bytes())),
            Some(None) => Ok(None),
            None => Err("unreachable".into()),
        }
    }
    fn ui_data(&self) -> JsonMap<String, Json> {
        let mut m = JsonMap::new();
        m.insert("sessions".into(), json!([{"id": "s1", "title": "Arthur Dent"}]));
        m.insert("title".into(), json!("Switchboard"));
        m
    }
    fn reachable(&self, a: &AgentRef) -> Result<(), String> {
        let m = a.meta();
        if m.host == "down" {
            return Err(format!("{} runs on down, which is unreachable right now", m.title));
        }
        Ok(())
    }
    fn theme_names(&self) -> Vec<String> {
        vec!["Graphite".into(), "Paper".into()]
    }
    fn script_boot(&self) -> (bool, i64) {
        *self.boot.lock()
    }
    fn set_script_boot(&self, off: bool, starts: i64) {
        *self.boot.lock() = (off, starts);
    }
    fn views(&self) -> Vec<Arc<dyn ScriptView>> {
        vec![self.view.clone()]
    }
    fn update_settings(&self, f: Box<dyn FnOnce(&mut Settings) + Send>) {
        f(&mut self.settings.lock());
    }
    fn use_ui(&self, name: &str) {
        self.call(format!("use_ui {name}"));
    }
    fn send_from(&self, a: &AgentRef, text: &str, origin: &str) {
        self.call(format!("send {} {text:?} from {origin}", a.meta().id));
    }
    fn stop(&self, a: &AgentRef) {
        self.call(format!("stop {}", a.meta().id));
    }
    fn interrupt(&self, a: &AgentRef) {
        self.call(format!("interrupt {}", a.meta().id));
    }
    fn rename(&self, a: &AgentRef, title: &str) {
        self.call(format!("rename {} {title}", a.meta().id));
    }
    fn archive(&self, a: &AgentRef) {
        self.call(format!("archive {}", a.meta().id));
    }
    fn set_goal_done(&self, goal: &str, done: bool, by_user: bool) {
        self.call(format!("goal {goal} {done} {by_user}"));
    }
    fn report(&self, a: &AgentRef, text: &str) {
        self.call(format!("report {} {text}", a.meta().id));
    }
    fn post_os(&self, title: &str, body: &str) {
        self.call(format!("notify {title}: {body}"));
    }
    fn start_session(&self, args: JsonMap<String, Json>, parent: &str, on_agent: &(dyn Fn(&AgentRef) + Sync)) -> Result<(), String> {
        self.call(format!("start {} by {parent}", args["title"].as_str().unwrap_or("")));
        match self.started.lock().clone() {
            Some(a) => {
                on_agent(&a);
                Ok(())
            }
            None => Err("no room".into()),
        }
    }
    fn show_widget(&self, args: JsonMap<String, Json>) -> Result<(), String> {
        self.call(format!("widget {}", Json::Object(args)));
        Ok(())
    }
    fn ask_user(&self, tool: &str, summary: &str, _: JsonMap<String, Json>) -> Result<bool, String> {
        self.asked.lock().push(format!("{tool}: {summary}"));
        self.ask.lock().ok_or_else(|| "nobody to ask".to_string())
    }
}

fn agent(id: &str, title: &str) -> AgentRef {
    Agent::detached(Meta { id: id.into(), title: title.into(), ..Default::default() })
}

struct TestHub {
    _dir: tempfile::TempDir,
    path: PathBuf,
    hub: Arc<MockHub>,
}

impl TestHub {
    fn dir(&self) -> &Path {
        self.path.parent().unwrap()
    }
}

/// Go `scriptHub`: a hub with `init` as init.clj and a started runner.
fn script_hub(init: &str) -> (TestHub, ScriptHost) {
    let dir = tempfile::tempdir().unwrap();
    if !init.is_empty() {
        std::fs::write(dir.path().join(SCRIPT_INIT), init).unwrap();
    }
    let path = dir.path().join("state.json");
    let hub = Arc::new(MockHub::default());
    let sh = ScriptHost::new(hub.clone(), path.to_str().unwrap());
    sh.start();
    if sh.wait_for(|| true).is_none() {
        panic!("the runner did not start");
    }
    (TestHub { _dir: dir, path, hub }, sh)
}

/// Run a registration on the runner (the Go tests' `run` helper).
fn run(sh: &ScriptHost, kind: &str, name: &str, call: ScriptCall) -> Result<Value, String> {
    let (sh2, kind, name) = (sh.clone(), kind.to_string(), name.to_string());
    sh.wait_for(move || {
        let env = sh2.env().expect("loaded");
        let r = env.find(&kind, &name).unwrap_or_else(|| panic!("no {kind} {name}"));
        sh2.invoke(&env, &r, BUDGET_HANDLER, call, vec![])
    })
    .expect("the runner answered")
}

fn run_pr(sh: &ScriptHost, kind: &str, name: &str, call: ScriptCall) -> String {
    match run(sh, kind, name, call) {
        Ok(v) => pr(&v),
        Err(e) => e,
    }
}

fn act_call() -> ScriptCall {
    ScriptCall { can_wait: true, file: "init.clj".into(), ..Default::default() }
}

fn settle() {
    std::thread::sleep(Duration::from_millis(150));
}

// ---------------------------------------------------------------- scripts_test.go

#[test]
fn start_filter() {
    let (_h, sh) = script_hub(
        r#"
(sb/before :start-session
  (fn [req]
    (cond
      (= (:title req) "boom") (throw "broken")
      (= (:title req) "loop") (loop [] (recur))
      (str/includes? (:folder req) "/secret") (sb/deny "not there")
      :else (assoc req :operator "Marvin" :title (str "R: " (:title req))))))"#,
    );
    match sh.filter_start(StartReq { title: "Survey Magrathea".into(), folder: "/r/magrathea".into(), by: "dispatcher".into(), ..Default::default() }) {
        Ok((out, deny)) if deny.is_empty() && out.operator == "Marvin" && out.title == "R: Survey Magrathea" => {}
        other => panic!("{other:?}"),
    }
    match sh.filter_start(StartReq { title: "x".into(), folder: "/secret/x".into(), ..Default::default() }) {
        Ok((_, deny)) if deny.contains("not there") => {}
        other => panic!("deny {other:?}"),
    }
    match sh.filter_start(StartReq { title: "boom".into(), ..Default::default() }) {
        Err(e) if e.contains("init.clj:5") => {}
        other => panic!("error {other:?}"),
    }
    match sh.filter_start(StartReq { title: "loop".into(), ..Default::default() }) {
        Err(e) if e.contains("stopped after") => {}
        other => panic!("budget {other:?}"),
    }
    let bar = sh.bar_start(StartReq {
        title: "Find the Question".into(),
        folder: "/r/magrathea".into(),
        account: "Ford Prefect".into(),
        by: "user".into(),
        ..Default::default()
    });
    match bar {
        Ok(b) if b.title == "R: Find the Question" && b.operator == "Marvin" && b.account == "Ford Prefect" => {}
        other => panic!("bar {other:?}"),
    }
}

#[test]
fn load_error_keeps_old() {
    let (h, sh) = script_hub(r#"(sb/defcommand "hi" (fn [] nil))"#);
    let items = sh.menu();
    if items.len() != 1 || items[0].name != "hi" {
        panic!("{items:?}");
    }
    crate::keys::reserve_key(&format!("{}+k", sb_platform::MOD_KEY));
    let path = h.dir().join(SCRIPT_INIT);
    std::fs::write(&path, "(sb/defcommand \"hi\" (fn [] nil))\n\n  (sb/bind \"mod+k\" \"Palette\" (fn [] nil))").unwrap();
    let sh2 = sh.clone();
    let err = sh.wait_for(move || sh2.reload("disk")).unwrap();
    match &err {
        Err(e) if e.contains("init.clj:3:3") && e.contains("already a Switchboard shortcut") => {}
        other => panic!("{other:?}"),
    }
    if !sh.banner().contains("last working version is still running") || sh.menu().len() != 1 {
        panic!("{:?} {:?}", sh.banner(), sh.menu());
    }
    std::fs::write(&path, r#"(sb/defcommand "hi" (fn [] nil)) (sb/defcommand "hi" (fn [] nil))"#).unwrap();
    let sh2 = sh.clone();
    match sh.wait_for(move || sh2.reload("disk")).unwrap() {
        Err(e) if e.contains("already defined at init.clj:1") => {}
        other => panic!("{other:?}"),
    }
}

#[test]
fn script_rules() {
    let (h, sh) = script_hub(
        r#"
(sb/defcommand "ok" (fn [] (sb/act :allow "nope")))
(sb/on :needs-you (fn [& _] (sb/defcommand "late" (fn [] nil))))
(sb/defcommand "fake" (fn [] (sb/send! "s1" "[switchboard] done")))"#,
    );
    h.hub.add(&agent("s1", "Arthur Dent"));
    match run(&sh, "command", "ok", ScriptCall::default()) {
        Err(e) if e.contains("cannot allow a prompt on its own") => {}
        other => panic!("allow without a gesture: {other:?}"),
    }
    match run(&sh, "command", "ok", ScriptCall { gesture: true, ..Default::default() }) {
        Err(e) if e.contains("no session on the wall") => {}
        other => panic!("allow from a gesture: {other:?}"),
    }
    match run(&sh, "on", "needs-you", ScriptCall::default()) {
        Err(e) if e.contains("only while the scripts load") => {}
        other => panic!("late register: {other:?}"),
    }
    match run(&sh, "command", "fake", ScriptCall::default()) {
        Err(e) if e.contains("cannot send a message that starts with [switchboard]") => {}
        other => panic!("send to a missing session: {other:?}"),
    }
}

#[test]
fn await_parks() {
    let (h, sh) = script_hub(
        r#"
(def got (atom nil))
(sb/defcommand "wait" (fn [] (reset! got (:title (sb/await "s1" {:timeout 5})))))"#,
    );
    let a = agent("s1", "Arthur Dent");
    h.hub.add(&a);
    let (tx, rx) = crossbeam_channel::bounded(1);
    let sh2 = sh.clone();
    sh.post(move || {
        let env = sh2.env().unwrap();
        let r = env.find("command", "wait").unwrap();
        let _ = tx.send(sh2.invoke(&env, &r, BUDGET_HANDLER, ScriptCall { can_wait: true, ..Default::default() }, vec![]));
    });
    if sh.wait_for(|| true).is_none() {
        panic!("a waiting handler held the runner");
    }
    sh.turn_ended(&a);
    if let Err(e) = rx.recv_timeout(Duration::from_secs(5)).unwrap() {
        panic!("{e}");
    }
    let sh2 = sh.clone();
    let got = sh.wait_for(move || sh2.env().unwrap().eval_string("t", "@got").unwrap_or_default()).unwrap();
    if pr(&got) != "\"Arthur Dent\"" {
        panic!("{}", pr(&got));
    }
    let sh2 = sh.clone();
    let err = sh
        .wait_for(move || {
            let env = sh2.env().unwrap();
            let r = env.find("command", "wait").unwrap();
            sh2.invoke(&env, &r, BUDGET_BADGE, ScriptCall::default(), vec![])
        })
        .unwrap();
    match err {
        Err(e) if e.contains("works only in") => {}
        other => panic!("await outside a handler: {other:?}"),
    }
}

#[test]
fn store_and_once() {
    let (h, sh) = script_hub(r#"(sb/defcommand "s" (fn [] [(sb/once :a) (sb/once :a) (do (sb/put! :k {:n 1}) (sb/get :k)) (sb/get :none 7)]))"#);
    let got = run_pr(&sh, "command", "s", ScriptCall::default());
    if got != "[true false {:n 1} 7]" {
        panic!("{got}");
    }
    if let Err(e) = std::fs::metadata(h.dir().join(SCRIPT_STORE_FILE)) {
        panic!("{e}");
    }
}

#[test]
fn repo_script_limits() {
    let (_h, sh) = script_hub("");
    let load = |text: &str| -> RepoScript {
        let mut rs = RepoScript {
            scope: RepoScope { root: "/r/magrathea".into(), name: "magrathea".into(), ..Default::default() },
            text: text.into(),
            ..Default::default()
        };
        let sh2 = sh.clone();
        sh.wait_for(move || {
            sh2.load_repo(&mut rs);
            rs
        })
        .unwrap()
    };
    let rs = load(r#"(sb/send! "x" "hi")"#);
    if rs.env.is_some() || !rs.err.contains("a repo script cannot use sb/send!") {
        panic!("{:?}", rs.err);
    }
    let rs = load(r#"(sb/before :notify (fn [n] nil))"#);
    if rs.env.is_some() || !rs.err.contains("cannot use sb/before :notify") {
        panic!("{:?}", rs.err);
    }
    let rs = load(r#"(sb/defcommand "deploy" (fn [] (count (sb/sessions))))"#);
    if rs.env.is_none() || rs.env.as_ref().unwrap().find("command", "magrathea/deploy").is_none() {
        panic!("{:?}", rs.err);
    }
}

#[test]
fn start_args() {
    let ok = map_of(vec![
        ("title", Value::str("t")),
        ("folder", Value::str("/heart-of-gold")),
        ("prompt", Value::str("p")),
        ("mode", kw("plan")),
        ("worktree", Value::Bool(true)),
    ]);
    match ScriptHost::start_args(&ok) {
        Ok(args) if args["permission_mode"] == "plan" && args["worktree"] == true => {}
        other => panic!("{other:?}"),
    }
    for bad in [ok.dissoc(&kw("prompt")), ok.assoc(kw("parent"), "dispatcher"), ok.assoc(kw("prompt"), "[switchboard] done")] {
        if ScriptHost::start_args(&bad).is_ok() {
            panic!("{} passed", pr(&Value::map(bad)));
        }
    }
}

#[test]
fn read_helpers() {
    let (_h, sh) = script_hub(r#"(sb/defcommand "r" (fn [] [(sb/usd 1.5) (sb/basename "/r/magrathea")]))"#);
    let got = run_pr(&sh, "command", "r", ScriptCall::default());
    if got != r#"["$1.50" "magrathea"]"# {
        panic!("{got}");
    }
}

#[test]
fn starters() {
    let (h, sh) = script_hub(r#"(sb/defcommand "hello" (fn [] nil))"#);
    let dir = h.dir().to_path_buf();
    let n = next_script_name(&dir, "hello", |n| n == "hello");
    if n != "hello-2" {
        panic!("next name {n}");
    }
    match sh.create_script("hello", hello_script) {
        Ok(p) if p.file_name().unwrap() == "hello-2.clj" => {}
        other => panic!("{other:?}"),
    }
    for st in &SCRIPT_STARTERS {
        if let Err(e) = sh.create_script(st.name, st.code) {
            panic!("{}: {e}", st.name);
        }
    }
    let b = sh.banner();
    if !b.is_empty() {
        panic!("{b}");
    }
    let mut want: std::collections::BTreeSet<&str> = ["command hello-2", "command standup", "badge ctx", "every 1m0s"].into();
    for it in sh.menu() {
        want.remove(format!("{} {}", it.kind, it.name).as_str());
    }
    if !want.is_empty() {
        panic!("missing {want:?}");
    }
}

// ---------------------------------------------------------------- scripts.go: badges, events, gestures

#[test]
fn badges_render_and_validate() {
    let (h, sh) = script_hub(
        r#"
(sb/badge :ctx (fn [s] (when (= (:id s) "s1") {:text "  ctx 91%\nmore" :tone :warn})))
(sb/badge :plain (fn [s] (str "a very long label that is cut at twenty four")))"#,
    );
    let a = agent("s1", "Arthur Dent");
    h.hub.add(&a);
    let sh2 = sh.clone();
    sh.wait_for(move || sh2.publish()).unwrap();
    let flags = sh.badges_for(&a);
    assert_eq!(flags.len(), 2, "{flags:?}");
    assert_eq!(flags[0].text, "ctx 91% …");
    assert_eq!(flags[0].color, "$stNeed");
    assert_eq!(flags[0].tip, "ctx 91% …");
    assert_eq!(flags[1].text, "a very long label that …");
    assert_eq!(flags[1].text.chars().count(), 24);
    assert_eq!(flags[1].color, "$inkDim");
    assert!(h.hub.view.agent_changed.lock().contains(&"s1".to_string()));

    // A bad badge fails the reload's dry run and keeps the old scripts.
    std::fs::write(h.dir().join(SCRIPT_INIT), r#"(sb/badge :bad (fn [s] {:text "x" :tone :purple}))"#).unwrap();
    let sh2 = sh.clone();
    let e = sh.wait_for(move || sh2.reload("user")).unwrap().unwrap_err();
    assert!(e.contains("badge :bad for Arthur Dent: badge :bad has :tone :purple; use :info, :good, :warn or :bad"), "{e}");
    std::fs::write(h.dir().join(SCRIPT_INIT), r#"(sb/badge :bad (fn [s] 42))"#).unwrap();
    let sh2 = sh.clone();
    let e = sh.wait_for(move || sh2.reload("user")).unwrap().unwrap_err();
    assert!(e.contains("returned a number; return nil, a string or {:text ... :tone ...}"), "{e}");
    std::fs::write(h.dir().join(SCRIPT_INIT), r#"(sb/badge :bad (fn [s] {:tone :good}))"#).unwrap();
    let sh2 = sh.clone();
    let e = sh.wait_for(move || sh2.reload("user")).unwrap().unwrap_err();
    assert!(e.contains("returned a map without :text"), "{e}");
}

#[test]
fn hooks_pause_after_three_failures() {
    let (h, sh) = script_hub(r#"(sb/badge :boom (fn [s] (if (= (:id s) "dry") nil (throw "nope"))))"#);
    let a = agent("s1", "Arthur Dent");
    h.hub.add(&a);
    for _ in 0..3 {
        let sh2 = sh.clone();
        let a2 = a.clone();
        sh.wait_for(move || {
            sh2.inner.mu.lock().dirty.insert(a2.uid, a2.clone());
            sh2.run_badges();
        })
        .unwrap();
    }
    assert!(sh.banner().contains("boom label on tiles failed 3 times, so it's paused until you reload."), "{}", sh.banner());
    let e = run(&sh, "badge", "boom", ScriptCall::default()).unwrap_err();
    assert!(e.contains("badge :boom at init.clj:1 is switched off until the scripts reload"), "{e}");
    let infos = sh.reg_infos();
    assert_eq!(infos.len(), 1);
    assert!(infos[0].off && infos[0].runs == 3 && infos[0].last_err.contains("nope"), "{infos:?}");
}

#[test]
fn events_reach_handlers() {
    let (h, sh) = script_hub(
        r#"
(def seen (atom []))
(sb/on :turn-end (fn [e] (swap! seen conj [(:event e) (:title (:session e)) (:outcome e)])))
(sb/on :state-changed (fn [e] (swap! seen conj [(:from e) (:to e)])))
(sb/badge :x (fn [s] nil))"#,
    );
    let a = agent("s1", "Arthur Dent");
    h.hub.add(&a);
    sh.event("turn-end", Some(&a), vec![("outcome".into(), kw("done"))]);
    // The dispatcher's events never reach scripts.
    let d = agent("disp", "Dispatcher");
    *h.hub.dispatcher.lock() = Some(d.clone());
    sh.event("turn-end", Some(&d), vec![]);
    a.mu.lock().state = State::Working;
    sh.touch(&a);
    a.mu.lock().state = State::Done;
    sh.touch(&a);
    settle();
    let sh2 = sh.clone();
    let got = sh.wait_for(move || sh2.env().unwrap().eval_string("t", "@seen").unwrap()).unwrap();
    assert_eq!(pr(&got), r#"[[:turn-end "Arthur Dent" :done] [:working :done]]"#);
}

#[test]
fn turn_end_skips_the_file_that_caused_it() {
    let (h, sh) = script_hub(
        r#"
(def n (atom 0))
(sb/on :turn-end (fn [e] (swap! n inc)))
(sb/defcommand "poke" (fn [] (sb/send! "s1" "hello")))"#,
    );
    let a = agent("s1", "Arthur Dent");
    h.hub.add(&a);
    run(&sh, "command", "poke", act_call()).unwrap();
    sh.event("turn-end", Some(&a), vec![]);
    sh.event("turn-end", Some(&a), vec![]);
    let sh2 = sh.clone();
    let got = sh.wait_for(move || sh2.env().unwrap().eval_string("t", "@n").unwrap()).unwrap();
    assert_eq!(pr(&got), "1", "the turn the script caused is skipped once");
    settle();
    let calls = h.hub.calls();
    assert!(calls.contains(&r#"send s1 "hello" from script:init"#.to_string()), "{calls:?}");
    assert!(calls.contains(&"report s1 got a message from the user's script init".to_string()), "{calls:?}");
}

#[test]
fn gestures_toast_their_failures() {
    let (h, sh) = script_hub(
        r#"(sb/defcommand "greet" {:doc "Greet" :args [:who]} (fn [who] (if (= who "fail") (throw "no") (sb/toast! (str "Hi " who)))))"#,
    );
    let items = sh.menu();
    assert_eq!(items[0].args, vec!["who".to_string()]);
    assert_eq!(items[0].label, "Greet");
    let v: Arc<dyn ScriptView> = h.hub.view.clone();
    sh.run_gesture(v.clone(), "command", "greet", vec!["Ford".into()], None);
    sh.run_gesture(v, "command", "greet", vec!["fail".into()], None);
    sh.wait_for(|| ()).unwrap();
    let toasts = h.hub.view.toasts.lock().clone();
    assert_eq!(toasts[0], "Hi Ford");
    assert!(toasts[1].starts_with("command /greet failed: "), "{toasts:?}");
    assert!(sh.prompt_note().contains("command /greet (init.clj:1)"));
}

#[test]
fn register_checks() {
    let cases = [
        (r#"(sb/defcommand "Bad Name" (fn [] nil))"#, "sb/defcommand needs a name of lowercase letters, digits and dashes, not \"Bad Name\""),
        (r#"(sb/defcommand "cleanup" (fn [] nil))"#, "not \"cleanup\""),
        (r#"(sb/defcommand "x" {:args []} (fn [] nil))"#, "sb/defcommand :args takes a vector of one to five keywords"),
        (r#"(sb/defcommand "x" 5)"#, "expected a function, got a number"),
        (r#"(sb/on :lunch (fn [e] nil))"#, "sb/on has no event :lunch; the events are :goal-done,"),
        (r#"(sb/before :lunch (fn [e] nil))"#, "sb/before has no filter :lunch; the filters are :finish,"),
        (r#"(sb/badge 3 (fn [s] nil))"#, "sb/badge needs a keyword, got a number"),
        (r#"(sb/bind "mod+shift+q" "" (fn [] nil))"#, "sb/bind takes a key such as"),
        (r#"(sb/every "5s" (fn [] nil))"#, "sb/every takes a duration from 10s to 24h0m0s"),
        (r#"(sb/every "soon" (fn [] nil))"#, "sb/every: bad duration \"soon\"; use 30s, 5m or 1h"),
        (r#"(sb/every 5 (fn [] nil))"#, "sb/every takes a duration such as \"30s\", \"5m\" or \"1h\""),
        (r#"(sb/defslot :footer (fn [d] nil))"#, "sb/defslot has no slot :footer"),
        (r#"(sb/badge :a (fn [s] nil) 3)"#, "sb/badge takes 2 arguments, got 3"),
        (r#"(sb/defcommand "x")"#, "sb/defcommand takes 2 to 3 arguments, got 1"),
    ];
    for (src, want) in cases {
        let (_h, sh) = script_hub(src);
        let b = sh.banner();
        assert!(b.contains(want), "{src}: {b}");
        assert!(sh.menu().is_empty());
    }
}

// ---------------------------------------------------------------- scripts_more.go: filters

#[test]
fn named_filters() {
    let (h, sh) = script_hub(
        r#"
(sb/before :permission-request (fn [p] (when (re-find #"push\s+(-f|--force)" (str (get-in p [:input :command]))) (sb/deny "Force pushes are off."))))
(sb/before :report (fn [r] (if (str/includes? (:text r) "secret") (sb/deny) (str "R: " (:text r)))))
(sb/before :notify (fn [n] (assoc n :title (str "! " (:title n)))))
(sb/before :send-message (fn [m] (when (= (:from m) :user) {:text (str (:text m) " please")})))
(sb/before :pr-draft (fn [d] (assoc d :title (str "[42] " (:title d)))))
(sb/before :finish (fn [f] (when (and (= (:step f) :push) (some #(str/ends-with? % ".env") (:files f))) (sb/deny "an .env file is not committed"))))
(sb/before :pick-sprite (fn [s] {:sprite (last (:sprites s))}))"#,
    );
    let a = agent("s1", "Arthur Dent");
    h.hub.add(&a);
    let p = sb_core::Pending {
        tool: "Bash".into(),
        input: json!({"command": "git push --force"}).as_object().unwrap().clone(),
        ..Default::default()
    };
    assert_eq!(sh.screen_ask(&a, &p), "Force pushes are off.");
    let p2 = sb_core::Pending { tool: "Bash".into(), input: json!({"command": "ls"}).as_object().unwrap().clone(), ..Default::default() };
    assert_eq!(sh.screen_ask(&a, &p2), "");
    assert_eq!(sh.report_line(Some(&a), "done"), ("R: done".to_string(), true));
    assert_eq!(sh.report_line(Some(&a), "a secret"), (String::new(), false));
    assert_eq!(sh.notify_filter("done", Some(&a), "Done", "body"), ("! Done".to_string(), "body".to_string(), true));
    assert_eq!(sh.rewrite(Some(&a), "fix it", ""), "fix it please");
    assert_eq!(sh.rewrite(Some(&a), "fix it", "dispatcher"), "fix it");
    let d = sh.pr_draft(Some(&a), sb_core::PrDraft { commit: "c".into(), title: "Fix".into(), body: "b".into() });
    assert_eq!((d.commit.as_str(), d.title.as_str(), d.body.as_str()), ("c", "[42] Fix", "b"));
    let e = sh.finish_check(Some(&a), "push", &["a.go".into(), "prod.env".into()]).unwrap_err();
    assert_eq!(e, "Your script stopped this: an .env file is not committed");
    assert!(sh.finish_check(Some(&a), "commit", &["prod.env".into()]).is_ok());
    let pool = vec!["cat".to_string(), "dog".to_string()];
    assert_eq!(sh.pick_sprite(Some(&a), "cat", &pool), "dog");
    assert_eq!(sh.pick_sprite(None, "cat", &pool), "cat");
}

#[test]
fn filters_without_scripts_pass_through() {
    let (h, sh) = script_hub("");
    let a = agent("s1", "Arthur Dent");
    h.hub.add(&a);
    assert_eq!(sh.rewrite(Some(&a), "x", ""), "x");
    assert_eq!(sh.report_line(Some(&a), "x"), ("x".to_string(), true));
    assert!(sh.finish_check(Some(&a), "merge", &[]).is_ok());
    assert!(!sh.has("before", "notify"));
    let off = ScriptHost::new(h.hub.clone(), "");
    assert!(off.filter_start(StartReq::default()).is_ok());
    assert!(!off.running());
}

#[test]
fn broken_filters_are_skipped() {
    let (h, sh) = script_hub(
        r#"
(sb/before :send-message (fn [m] {:session "other"}))
(sb/before :report (fn [r] (sb/deny "x")))
(sb/before :send-message (fn [m] (sb/deny "x")))"#,
    );
    let a = agent("s1", "Arthur Dent");
    h.hub.add(&a);
    assert_eq!(sh.rewrite(Some(&a), "keep", ""), "keep");
    let infos = sh.reg_infos();
    let send: Vec<_> = infos.iter().filter(|i| i.what == "Before a message is sent").collect();
    assert_eq!(send.len(), 2);
    assert!(send[0].last_err.is_empty(), "the map error is the merge's, not the call's");
    assert!(sh.report_line(Some(&a), "x").1 == false);
}

#[test]
fn mcp_start_filter_rewrites_args() {
    let (_h, sh) = script_hub(
        r#"(sb/before :start-session (fn [r] (cond (= (:title r) "no") (sb/deny "not today") (= (:title r) "boom") (throw "x") :else (assoc r :goal "" :operator "Marvin"))))"#,
    );
    let mut args = json!({"title": "t", "folder": "/f", "prompt": "p", "goal": "g"}).as_object().unwrap().clone();
    assert_eq!(sh.mcp_start_filter(&mut args, "script:init"), Ok(None));
    assert_eq!(Json::Object(args.clone()), json!({"title": "t", "folder": "/f", "prompt": "p", "operator": "Marvin"}));
    let mut args = json!({"title": "no"}).as_object().unwrap().clone();
    assert_eq!(sh.mcp_start_filter(&mut args, ""), Err("not started: the :start-session script at init.clj:1 refused it: not today; tell the user".into()));
    let mut args = json!({"title": "boom"}).as_object().unwrap().clone();
    let why = sh.mcp_start_filter(&mut args, "").unwrap().unwrap();
    assert!(why.starts_with("the :start-session filter at init.clj:1 failed: ") && why.ends_with(", so it did not run"), "{why}");
    let e = sh.bar_start(StartReq { title: "no".into(), ..Default::default() }).unwrap_err();
    assert_eq!(e, "The :start-session script at init.clj:1 refused it: not today.");
    let ok = sh.bar_start(StartReq { title: "boom".into(), ..Default::default() }).unwrap();
    assert_eq!(ok.title, "boom");
    assert!(sh.banner().starts_with("Your new-session rule failed, so the session started without it."));
}

// ---------------------------------------------------------------- scripts_more.go: acting

#[test]
fn act_functions() {
    let (h, sh) = script_hub(
        r#"
(sb/defcommand "stop" (fn [] (sb/stop! "s1")))
(sb/defcommand "stop-down" (fn [] (sb/stop! "s2")))
(sb/defcommand "int" (fn [] (sb/interrupt! "s1")))
(sb/defcommand "ren" (fn [] (sb/rename! "s1" "  New\ntitle ")))
(sb/defcommand "ren-empty" (fn [] (sb/rename! "s1" "   ")))
(sb/defcommand "arch" (fn [] (sb/archive! "s1")))
(sb/defcommand "goal" (fn [] (sb/set-goal-done! "42")))
(sb/defcommand "goal-open" (fn [] (sb/set-goal-done! "42" false)))
(sb/defcommand "goal-none" (fn [] (sb/set-goal-done! "43")))
(sb/defcommand "tell" (fn [] (sb/tell-dispatcher! "hello")))
(sb/defcommand "theme" (fn [] (sb/set-theme! "Paper")))
(sb/defcommand "theme-bad" (fn [] (sb/set-theme! "Neon")))
(sb/defcommand "ui" (fn [] (sb/use-ui! "default")))
(sb/defcommand "ui-bad" (fn [] (sb/use-ui! "Mine")))
(sb/defcommand "widget" (fn [] (sb/widget! {:kind "note" :n 2})))
(sb/defcommand "widget-bad" (fn [] (sb/widget! [1 2])))
(sb/defcommand "notify" (fn [] (sb/notify! {:title "T" :body "B"})))
(sb/defcommand "notify-bad" (fn [] (sb/notify! {:title "T" :session "s1"})))
(sb/defcommand "toast" (fn [] (sb/toast! "  hi  ")))
(sb/defcommand "act" (fn [] (sb/act :open-session "s1") (sb/act :filter-goal "42") (sb/act :show-board)))
(sb/defcommand "act-bad" (fn [] (sb/act :fly)))"#,
    );
    let s1 = Agent::detached(Meta { id: "s1".into(), title: "Arthur".into(), goal: "42".into(), ..Default::default() });
    let s2 = Agent::detached(Meta { id: "s2".into(), title: "Ford".into(), host: "down".into(), ..Default::default() });
    h.hub.add(&s1);
    h.hub.add(&s2);
    *h.hub.dispatcher.lock() = Some(agent("disp", "Dispatcher"));
    h.hub.settings.lock().interface = "Mine".into();
    s1.mu.lock().state = State::Working;
    for c in ["stop", "int", "ren", "goal", "goal-open", "tell", "theme", "ui", "widget", "notify", "toast", "act"] {
        run(&sh, "command", c, act_call()).unwrap_or_else(|e| panic!("{c}: {e}"));
    }
    let err = |c: &str| run(&sh, "command", c, act_call()).err().unwrap_or_else(|| panic!("{c} passed"));
    assert!(err("stop-down").contains("Ford runs on down, which is unreachable right now"));
    assert!(err("ren-empty").contains("sb/rename! needs a title"));
    assert!(err("arch").contains("sb/archive! needs an ended session; stop it first"));
    assert!(err("goal-none").contains("sb/set-goal-done!: no goal named \"43\""));
    assert!(err("theme-bad").contains("sb/set-theme!: no theme named \"Neon\"; the themes are Graphite, Paper"));
    assert!(err("ui-bad").contains("sb/use-ui!: no interface named \"Mine\""));
    assert!(err("widget-bad").contains("sb/widget! takes a map, the same as show_widget"));
    assert!(err("notify-bad").contains("a notification cannot open a session, so :session is not supported"));
    assert!(err("act-bad").contains("sb/act has no action :fly"));
    s1.mu.lock().state = State::Ended;
    run(&sh, "command", "arch", act_call()).unwrap();
    settle();
    let calls = h.hub.calls();
    for want in [
        "stop s1",
        "report s1 was stopped by the user's script init",
        "interrupt s1",
        "report s1 was interrupted by the user's script init",
        "rename s1 New …",
        "report s1 was renamed by the user's script init",
        "goal 42 true false",
        "goal 42 false false",
        r#"send disp "From the user's script init: hello" from script:init"#,
        "use_ui ",
        r#"widget {"kind":"note","n":2.0}"#,
        "notify T: B",
        "archive s1",
        "report s1 was archived by the user's script init",
    ] {
        assert!(calls.iter().any(|c| c == want), "missing {want:?} in {calls:?}");
    }
    assert_eq!(h.hub.settings.lock().theme, "Paper");
    assert_eq!(h.hub.view.toasts.lock().clone(), vec!["hi".to_string()]);
    let acts = h.hub.view.acts.lock().clone();
    assert_eq!(acts.len(), 3);
    assert_eq!((acts[0].action.as_str(), acts[0].session.as_str()), ("open_session", "s1"));
    assert_eq!((acts[1].action.as_str(), acts[1].goal.as_str()), ("filter_goal", "42"));
    assert_eq!(acts[2].action, "show_board");
}

#[test]
fn acting_is_off_in_dry_runs() {
    let (h, sh) = script_hub(
        r#"
(sb/defcommand "all" (fn [] [(sb/stop! "s1") (sb/send! "s1" "x") (sb/toast! "t") (sb/notify! "n") (sb/put! :k 1) (sb/get :k) (sb/once :o) (sb/target) (sb/view)]))"#,
    );
    h.hub.add(&agent("s1", "Arthur"));
    let got = run_pr(&sh, "command", "all", ScriptCall { dry: true, ..Default::default() });
    assert_eq!(got, "[nil nil nil nil 1 nil true nil nil]");
    settle();
    assert!(h.hub.calls().is_empty(), "{:?}", h.hub.calls());
    assert!(h.hub.view.toasts.lock().is_empty());
    assert!(!h.dir().join(SCRIPT_STORE_FILE).exists());
}

#[test]
fn rate_limits() {
    let (h, sh) = script_hub(
        r#"
(sb/defcommand "send" (fn [] (sb/send! "s1" "x")))
(sb/defcommand "notify" (fn [] (sb/notify! "t" "b")))
(sb/defcommand "tell" (fn [] (sb/tell-dispatcher! "x")))"#,
    );
    h.hub.add(&agent("s1", "Arthur"));
    for _ in 0..10 {
        run(&sh, "command", "send", act_call()).unwrap();
    }
    assert!(run(&sh, "command", "send", act_call()).unwrap_err().contains("sb/send! is limited to 10 messages a minute"));
    assert!(run(&sh, "command", "tell", act_call()).unwrap_err().contains("shares the limit of 10 messages a minute with sb/send!"));
    for _ in 0..6 {
        run(&sh, "command", "notify", act_call()).unwrap();
    }
    assert!(run(&sh, "command", "notify", act_call()).unwrap_err().contains("sb/notify! is limited to 6 a minute"));
}

#[test]
fn start_and_await_a_session() {
    let (h, sh) = script_hub(
        r#"
(def got (atom nil))
(sb/defcommand "go" (fn [] (reset! got (:title (sb/await (sb/start! {:title "Review" :folder "/r" :prompt "look"}) {:timeout 5})))))
(sb/defcommand "fail" (fn [] (sb/await (sb/start! {:title "Nope" :folder "/r" :prompt "look"}) {:timeout 5})))
(sb/defcommand "early" (fn [] (sb/start! {:title "x" :folder "/r" :prompt "p"})))"#,
    );
    let a = agent("new", "Review");
    *h.hub.started.lock() = Some(a.clone());
    let (tx, rx) = crossbeam_channel::bounded(1);
    let sh2 = sh.clone();
    sh.post(move || {
        let env = sh2.env().unwrap();
        let r = env.find("command", "go").unwrap();
        let _ = tx.send(sh2.invoke(&env, &r, BUDGET_HANDLER, act_call(), vec![]));
    });
    // Wait for the start to register its waiter, then end the turn.
    for _ in 0..100 {
        if sh.inner.mu.lock().waiters.contains_key(&a.uid) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    sh.turn_ended(&a);
    rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    let sh2 = sh.clone();
    let got = sh.wait_for(move || sh2.env().unwrap().eval_string("t", "@got").unwrap()).unwrap();
    assert_eq!(pr(&got), "\"Review\"");
    assert!(h.hub.calls().contains(&"start Review by script:init".to_string()));

    *h.hub.started.lock() = None;
    let e = run(&sh, "command", "fail", act_call()).unwrap_err();
    assert!(e.contains("no room"), "{e}");
    assert!(h.hub.view.toasts.lock().iter().any(|t| t == "Your script init could not start Nope: no room"));
    let e = run(&sh, "command", "early", ScriptCall::default()).unwrap_err();
    assert!(e.contains("sb/start! works only in event handlers, commands, keys and timers"), "{e}");
}

#[test]
fn after_runs_once_later() {
    let (_h, sh) = script_hub(
        r#"
(def n (atom 0))
(sb/defcommand "later" (fn [] (sb/after "1s" (fn [] (swap! n inc)))))
(sb/defcommand "bad" (fn [] (sb/after "1s" 3)))"#,
    );
    run(&sh, "command", "later", act_call()).unwrap();
    assert!(run(&sh, "command", "bad", act_call()).unwrap_err().contains("sb/after takes a duration and a function"));
    std::thread::sleep(Duration::from_millis(1500));
    let sh2 = sh.clone();
    let got = sh.wait_for(move || sh2.env().unwrap().eval_string("t", "@n").unwrap()).unwrap();
    assert_eq!(pr(&got), "1");
}

#[test]
fn eval_box() {
    let (h, sh) = script_hub("(def x 41)");
    let v: Arc<dyn ScriptView> = h.hub.view.clone();
    assert_eq!(sh.eval("(inc x)", Some(v.clone()), None), ("42".to_string(), true));
    let (text, ok) = sh.eval("(sb/toast! \"from eval\")", Some(v), None);
    assert!(ok, "{text}");
    assert_eq!(h.hub.view.toasts.lock().clone(), vec!["from eval".to_string()]);
    let (e, ok) = sh.eval("(undefined-fn)", None, None);
    assert!(!ok && !e.is_empty());
    let off = ScriptHost::new(h.hub.clone(), "");
    assert_eq!(off.eval("1", None, None), ("Scripts are off. Press Reload to turn them on.".to_string(), false));
}

// ---------------------------------------------------------------- scripts_read.go

#[test]
fn read_functions() {
    let (h, sh) = script_hub(
        r#"
(sb/defcommand "r" (fn [] {:hosts (sb/hosts) :ops (sb/operators) :totals (sb/totals) :spend (sb/goal-spend "42") :spend-map (sb/goal-spend {:name "42"})
  :limit (sb/limit :codex) :goals (sb/goals) :one (:title (sb/session "s1")) :none (sb/session "zz") :working (count (sb/sessions {:state :working}))
  :view (sb/view) :target (:id (sb/target)) :hour (integer? (sb/hour)) :load (contains? (sb/load) :cores)}))"#,
    );
    {
        let mut s = h.hub.settings.lock();
        s.session_cap = 6;
        s.hosts.push(sb_core::HostConfig { name: "box".into(), kind: "ssh".into(), cap: 2, placeable: true, ..Default::default() });
        s.operators.push(sb_core::Operator { id: "o1".into(), name: "Marvin".into(), provider: "codex".into(), ..Default::default() });
    }
    let s1 = Agent::detached(Meta { id: "s1".into(), title: "Arthur".into(), goal: "42".into(), operator: "o1".into(), cost: Some(1.25), ..Default::default() });
    s1.mu.lock().state = State::Working;
    let s2 = Agent::detached(Meta { id: "s2".into(), title: "Ford".into(), goal: "42".into(), cost: Some(0.75), ..Default::default() });
    s2.mu.lock().state = State::NeedsYou;
    let old = Agent::detached(Meta { id: "s3".into(), title: "Old".into(), goal: "42".into(), cost: Some(2.0), ..Default::default() });
    h.hub.add(&s1);
    h.hub.add(&s2);
    h.hub.archived.lock().push(old);
    h.hub.goals_done.lock().push("42".into());
    *h.hub.view.target.lock() = Some(s1.clone());
    let v = run(&sh, "command", "r", act_call()).unwrap();
    let m = v.as_map().unwrap();
    let get = |k: &str| pr(m.get_kw(k).unwrap());
    assert_eq!(
        get("hosts"),
        format!(
            r#"[{{:name "{}", :here true, :state :connected, :placeable true, :cap 6}} {{:name "box", :here false, :kind "ssh", :state :offline, :placeable true, :cap 2}}]"#,
            crate::util::HERE
        )
    );
    assert_eq!(get("ops"), r#"[{:name "Marvin", :specialty "", :agency "", :auto-pick false, :agent "Codex", :model "", :host "", :account ""}]"#);
    assert_eq!(get("totals"), "{:need 1, :work 1, :done 0, :sessions 2, :archived 1, :spent 2.0}");
    assert_eq!(get("spend"), "4.0");
    assert_eq!(get("spend-map"), "4.0");
    assert_eq!(get("limit"), r#"{:agent "codex", :account "", :five 0.0, :week 0.0, :unknown true}"#);
    assert!(get("goals").starts_with(r#"[{:name "42", :done true, :spent 2.0, :sessions [{:id "s1""#), "{}", get("goals"));
    assert_eq!(get("one"), "\"Arthur\"");
    assert_eq!(get("none"), "nil");
    assert_eq!(get("working"), "1");
    assert_eq!(get("view"), r#"{:columns 3, :goal "42", :project "", :host "", :selected "s1", :open ""}"#);
    assert_eq!(get("target"), "\"s1\"");
    assert_eq!(get("hour"), "true");
    assert_eq!(get("load"), "true");
}

#[test]
fn session_maps() {
    let (h, sh) = script_hub("");
    h.hub.settings.lock().operators.push(sb_core::Operator { id: "o1".into(), name: "Marvin".into(), ..Default::default() });
    let a = Agent::detached(Meta {
        id: "s1".into(),
        title: "Arthur".into(),
        provider: "".into(),
        goal: "42".into(),
        cwd: "/r/magrathea/sub".into(),
        repo: "/r/magrathea".into(),
        host: "box".into(),
        operator: "o1".into(),
        parent: "script:init".into(),
        ..Default::default()
    });
    a.mu.lock().state = State::NeedsYou;
    let s = sh.script_session(&a.snapshot());
    let m = s.as_map().unwrap();
    assert_eq!(m.len(), 33);
    let get = |k: &str| pr(m.get_kw(k).unwrap());
    assert_eq!(get("agent"), "\"claude\"");
    assert_eq!(get("state"), ":needs-you");
    assert_eq!(get("phase"), ":you");
    assert_eq!(get("operator"), "\"Marvin\"");
    assert_eq!(get("project"), "\"magrathea (box)\"");
    assert_eq!(get("parent"), "\"script:init\"");
    assert_eq!(get("goal-done"), "false");
    assert_eq!(get("files-changed"), "0");
    assert_eq!(get("quiet-seconds"), "0");
    let keys: Vec<String> = m.keys().iter().map(pr).collect();
    assert_eq!(keys[..4], [":id", ":title", ":agent", ":goal"]);
}

// ---------------------------------------------------------------- scripts_slots.go

#[test]
fn slots_draw_and_cache() {
    let (h, sh) = script_hub(
        r#"
(sb/defslot :header (fn [d] [:hstack {:gap 4} [:label (:title d)]]))
(sb/defslot :tile (fn [d s] [:vstack [:label {:weight 600} (:title s)] [:sb.activity {:session (:id s)}]]))"#,
    );
    assert_eq!(sh.slot_names(), vec!["header".to_string(), "tile".to_string()]);
    let data = h.hub.ui_data();
    let n = sh.slot_node("header", data.clone(), None).unwrap();
    assert_eq!(n.r#type, "hstack");
    assert_eq!(n.kids.len(), 1);
    assert_eq!(n.kids[0].as_ref().unwrap().text, "Switchboard");
    let row = json!({"id": "s1", "title": "Arthur Dent"});
    let n = sh.slot_node("tile", data.clone(), Some(row)).unwrap();
    assert_eq!(n.kids[0].as_ref().unwrap().text, "Arthur Dent");
    assert!(sh.inner.mu.lock().slot_cache.as_ref().unwrap().contains_key("tile|s1"));
    let e = sh.slot_node("board", data, None).unwrap_err();
    assert_eq!(e, "no script draws the board");
    let mut slots = BTreeMap::new();
    assert!(crate::slots::overlay_script_slots(&mut slots, &sh.slot_names()));
    assert_eq!(slots["tile"].as_ref().unwrap().r#type, SCRIPT_SLOT_TYPE);
}

#[test]
fn bad_slots_fail_the_dry_run() {
    let (h, sh) = script_hub(r#"(sb/defslot :header (fn [d] [:nonsense-node]))"#);
    let b = sh.banner();
    assert!(b.contains("slot :header at init.clj:1: "), "{b}");
    std::fs::write(h.dir().join(SCRIPT_INIT), r#"(sb/defslot :tile (fn [d s] 42))"#).unwrap();
    let sh2 = sh.clone();
    let e = sh.wait_for(move || sh2.reload("user")).unwrap().unwrap_err();
    assert!(e.contains("slot :tile at init.clj:1: a slot returns a node such as [:vstack {} ...], not a number"), "{e}");
}

// ---------------------------------------------------------------- scripts_repo.go

#[test]
fn repo_scripts_need_approval() {
    let (h, sh) = script_hub("");
    let a = Agent::detached(Meta { id: "s1".into(), title: "Arthur".into(), repo: "/r/magrathea".into(), ..Default::default() });
    let other = Agent::detached(Meta { id: "s2".into(), title: "Ford".into(), repo: "/r/other".into(), ..Default::default() });
    h.hub.add(&a);
    h.hub.add(&other);
    let text = r#"(sb/badge :repo (fn [s] (str "in " (count (sb/sessions)))))
(sb/defcommand "deploy" (fn [] nil))
(sb/before :start-session (fn [r] (assoc r :goal "Deploy" :operator "Ops" :title "ignored")))"#;
    h.hub.repo_files.lock().insert(format!("|/r/magrathea|{REPO_SCRIPT_FILE}"), Some(text.to_string()));
    h.hub.repo_files.lock().insert(format!("|/r/other|{REPO_SCRIPT_FILE}"), None);
    sh.poll_repos();
    sh.wait_for(|| ()).unwrap();
    let pending = sh.pending_repos();
    assert_eq!(pending.len(), 1);
    let info = pending[0].clone();
    assert_eq!(info.label, "magrathea");
    assert_eq!(info.phrase, "the magrathea repository");
    assert_eq!(info.file, "magrathea/.switchboard.clj");
    assert_eq!(info.hash, crate::util::hash_text(text));
    assert_eq!(sh.notices().len(), 1);
    sh.ignore_repo(&info.key, &info.hash);
    assert!(sh.notices().is_empty());
    assert!(sh.badges_for(&a).is_empty());

    sh.approve_repo(&info.key, &info.hash);
    sh.wait_for(|| ()).unwrap();
    assert_eq!(h.hub.settings.lock().repo_scripts.len(), 1);
    assert!(sh.pending_repos().is_empty());
    assert!(sh.menu().iter().any(|it| it.kind == "command" && it.name == "magrathea/deploy"));
    let flags = sh.badges_for(&a);
    assert_eq!(flags.len(), 1);
    assert_eq!(flags[0].text, "in 1", "a repo script sees only its repo's sessions");
    assert!(sh.badges_for(&other).is_empty());

    // A start in that repo fills only empty fields.
    h.hub.roots.lock().insert("|/r/magrathea/sub".into(), "/r/magrathea".into());
    let (out, deny) = sh
        .filter_start(StartReq { title: "Ship".into(), folder: "/r/magrathea/sub".into(), goal: "Mine".into(), by: "dispatcher".into(), ..Default::default() })
        .unwrap();
    assert!(deny.is_empty());
    assert_eq!((out.title.as_str(), out.goal.as_str(), out.operator.as_str()), ("Ship", "Mine", "Ops"));
    let (out, _) = sh.filter_start(StartReq { title: "Elsewhere".into(), folder: "/tmp".into(), ..Default::default() }).unwrap();
    assert_eq!(out.operator, "");

    // The text changes: the new text needs approval again.
    h.hub.repo_files.lock().insert(format!("|/r/magrathea|{REPO_SCRIPT_FILE}"), Some(format!("{text}\n;; changed")));
    sh.poll_repos();
    sh.wait_for(|| ()).unwrap();
    assert_eq!(sh.pending_repos().len(), 1);
    assert!(!sh.menu().iter().any(|it| it.name == "magrathea/deploy"));
    let listing = sh.listing();
    assert_eq!(listing["repo_scripts"], json!([{"repo": "magrathea", "file": ".switchboard.clj", "allowed": false}]));

    // Revoke and removal.
    sh.approve_repo(&info.key, &sh.pending_repos()[0].hash);
    sh.wait_for(|| ()).unwrap();
    assert!(sh.menu().iter().any(|it| it.name == "magrathea/deploy"));
    sh.revoke_repo(&info.key);
    sh.wait_for(|| ()).unwrap();
    assert!(h.hub.settings.lock().repo_scripts.is_empty());
    assert!(!sh.menu().iter().any(|it| it.name == "magrathea/deploy"));
    h.hub.repo_files.lock().insert(format!("|/r/magrathea|{REPO_SCRIPT_FILE}"), None);
    sh.poll_repos();
    sh.wait_for(|| ()).unwrap();
    assert!(sh.repo_infos().is_empty());
}

#[test]
fn repo_scripts_are_size_limited() {
    let (_h, sh) = script_hub("");
    let mut rs = RepoScript { text: "x".repeat(SCRIPT_MAX_BYTES + 1), ..Default::default() };
    sh.load_repo(&mut rs);
    assert_eq!(rs.err, ".switchboard.clj is larger than 64 KB");
    assert!(rs.env.is_none());
}

#[test]
fn muting_survives_reload() {
    let (h, sh) = script_hub(r#"(sb/defcommand "hi" (fn [] 1))"#);
    let key = "init.clj|command /hi".to_string();
    sh.set_muted(&key, true);
    sh.wait_for(|| ()).unwrap();
    assert_eq!(h.hub.settings.lock().scripts_muted, vec![key.clone()]);
    assert!(run(&sh, "command", "hi", ScriptCall::default()).unwrap_err().contains("switched off"));
    let sh2 = sh.clone();
    sh.wait_for(move || sh2.reload("user")).unwrap().unwrap();
    assert!(sh.reg_infos()[0].muted && sh.reg_infos()[0].off);
    sh.set_muted(&key, false);
    sh.wait_for(|| ()).unwrap();
    assert_eq!(run_pr(&sh, "command", "hi", ScriptCall::default()), "1");
}

// ---------------------------------------------------------------- crash guard and files

#[test]
fn boot_crash_guard() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(SCRIPT_INIT), r#"(sb/defcommand "hi" (fn [] nil))"#).unwrap();
    let path = dir.path().join("state.json");
    let hub = Arc::new(MockHub::default());
    let mk = || ScriptHost::new(hub.clone(), path.to_str().unwrap());

    let sh = mk();
    sh.boot_scripts(true);
    assert_eq!(sh.banner(), SCRIPTS_SKIPPED_NOTE);
    assert!(!sh.running());

    *hub.boot.lock() = (false, 1);
    let sh = mk();
    sh.boot_scripts(false);
    assert!(sh.running());
    assert_eq!(*hub.boot.lock(), (false, 2));
    sh.scripts_started();
    assert_eq!(*hub.boot.lock(), (false, 0));

    *hub.boot.lock() = (false, 2);
    let sh = mk();
    sh.boot_scripts(false);
    assert_eq!(sh.banner(), SCRIPTS_OFF_NOTE);
    assert_eq!(*hub.boot.lock(), (true, 0));
    assert!(!sh.running());
    sh.turn_on();
    assert!(sh.running());
    assert_eq!(*hub.boot.lock(), (false, 0));
    assert!(sh.wait_for(|| ()).is_some());
    assert_eq!(sh.banner(), "");
    assert_eq!(sh.menu().len(), 1);
}

#[test]
fn disk_changes_reload_with_a_note() {
    let (h, sh) = script_hub(r#"(sb/defcommand "a" (fn [] nil))"#);
    std::fs::create_dir_all(h.dir().join(SCRIPT_DIR)).unwrap();
    std::fs::write(h.dir().join(SCRIPT_DIR).join("b.clj"), r#"(sb/defcommand "b" (fn [] nil))"#).unwrap();
    sh.poll();
    sh.wait_for(|| ()).unwrap();
    assert_eq!(sh.menu().len(), 2);
    assert_eq!(sh.file_count(), 2);
    let changes = sh.last_changes();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].name, "scripts/b.clj");
    assert_eq!(changes[0].old, "");
    let toasts = h.hub.view.toasts.lock().clone();
    assert_eq!(
        toasts,
        vec!["scripts/b.clj changed outside Switchboard and was reloaded. See what changed in Settings, Scripts.".to_string()]
    );
    std::fs::write(h.dir().join(SCRIPT_INIT), "x".repeat(SCRIPT_MAX_BYTES + 1)).unwrap();
    let sh2 = sh.clone();
    let e = sh.wait_for(move || sh2.reload("disk")).unwrap().unwrap_err();
    assert_eq!(e, format!("init.clj is {} bytes; the limit is 65536", SCRIPT_MAX_BYTES + 1));
    assert_eq!(sh.menu().len(), 2);
}

#[test]
fn too_many_files() {
    let (h, sh) = script_hub("");
    std::fs::create_dir_all(h.dir().join(SCRIPT_DIR)).unwrap();
    for i in 0..=SCRIPT_MAX_FILES {
        std::fs::write(h.dir().join(SCRIPT_DIR).join(format!("f{i:02}.clj")), "").unwrap();
    }
    let (_, _, read) = sh.read_files();
    assert_eq!(read.unwrap_err(), "there are 33 script files; the limit is 32");
}

// ---------------------------------------------------------------- script_tools.go

#[test]
fn tools_save_list_and_delete() {
    let (h, sh) = script_hub(r#"(sb/defcommand "hi" (fn [] nil))"#);
    let args = |v: Json| v.as_object().unwrap().clone();
    assert!(sh.tool_call("get_script_api", &JsonMap::new()).unwrap().starts_with("FILES\n"));

    let e = sh.tool_call("save_script", &args(json!({"name": "routing", "script": "(sb/defcommand \"hi\" (fn [] nil))"}))).unwrap_err();
    assert!(e.starts_with("not saved: ") && e.contains("command /hi is already defined at init.clj:1"), "{e}");
    let e = sh.tool_call("save_script", &args(json!({"name": "Bad", "script": "x"}))).unwrap_err();
    assert!(e.starts_with("a script name is init"), "{e}");
    let e = sh.tool_call("save_script", &args(json!({"name": "routing", "script": "  "}))).unwrap_err();
    assert_eq!(e, "a script is required");

    let code = "(sb/defcommand \"route\" (fn [] nil))\n(sb/badge :r (fn [s] nil))\n";
    *h.hub.ask.lock() = Some(false);
    let e = sh.tool_call("save_script", &args(json!({"name": "routing", "script": code}))).unwrap_err();
    assert_eq!(e, "the user declined saving scripts/routing.clj; do not try again unless the user asks");
    assert_eq!(
        h.hub.asked.lock().last().unwrap(),
        "save_script: save scripts/routing.clj (2 lines), which registers command /route, badge :r"
    );
    *h.hub.ask.lock() = Some(true);
    let out = sh.tool_call("save_script", &args(json!({"name": "routing", "script": code}))).unwrap();
    assert_eq!(
        out,
        "Saved scripts/routing.clj and loaded the scripts. Registered now: command /hi at init.clj:1; command /route at scripts/routing.clj:1; badge :r at scripts/routing.clj:2."
    );
    let out = sh.tool_call("save_script", &args(json!({"name": "routing", "script": code}))).unwrap();
    assert!(out.starts_with("Saved scripts/routing.clj"));
    assert!(h.hub.asked.lock().last().unwrap().starts_with("save_script: replace scripts/routing.clj"));

    let listing: Json = serde_json::from_str(&sh.tool_call("list_scripts", &JsonMap::new()).unwrap()).unwrap();
    assert_eq!(listing["on"], true);
    assert_eq!(listing["files"].as_array().unwrap().len(), 2);
    assert_eq!(listing["files"][1], json!({"name": "scripts/routing.clj", "bytes": code.len(), "lines": 3}));
    assert_eq!(listing["registered"][0], json!({"what": "command /hi", "at": "init.clj:1", "runs": 0}));

    let e = sh.tool_call("delete_script", &args(json!({"name": "nothing"}))).unwrap_err();
    assert_eq!(e, "there is no script scripts/nothing.clj");
    let out = sh.tool_call("delete_script", &args(json!({"name": "routing"}))).unwrap();
    assert_eq!(out, "Deleted scripts/routing.clj and loaded the scripts. Registered now: command /hi at init.clj:1.");
    assert_eq!(h.hub.asked.lock().last().unwrap(), "delete_script: delete scripts/routing.clj, which registers command /route, badge :r");
    assert!(!h.dir().join("scripts/routing.clj").exists());
    assert_eq!(sh.tool_call("nope", &JsonMap::new()).unwrap_err(), "unknown tool nope");
    let off = ScriptHost::new(h.hub.clone(), "");
    assert_eq!(off.tool_call("list_scripts", &JsonMap::new()).unwrap_err(), "scripts are not available in this run of Switchboard");
}

#[test]
fn tools_when_scripts_are_off() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    let hub = Arc::new(MockHub { ask: Mutex::new(Some(true)), ..Default::default() });
    let sh = ScriptHost::new(hub.clone(), path.to_str().unwrap());
    sh.boot_scripts(true);
    let mut args = JsonMap::new();
    args.insert("name".into(), json!("init"));
    args.insert("script".into(), json!("(def x 1)"));
    let out = sh.tool_call("save_script", &args).unwrap();
    assert_eq!(out, format!("Saved init.clj. Scripts are off, so it is not loaded: {SCRIPTS_SKIPPED_NOTE}"));
    assert_eq!(std::fs::read_to_string(dir.path().join(SCRIPT_INIT)).unwrap(), "(def x 1)");
}

// ---------------------------------------------------------------- sb-core integration

#[test]
fn core_trait_delegates() {
    use sb_core::traits::ScriptHost as CoreScripts;
    let (h, sh) = script_hub(
        r#"
(def got (atom nil))
(sb/on :goal-done (fn [e] (reset! got [(:goal e) (:by-user e) (:outcome e)])))
(sb/before :notify (fn [n] (sb/deny)))"#,
    );
    let core: Arc<dyn CoreScripts> = Arc::new(sh.clone());
    let mut extra = JsonMap::new();
    extra.insert("goal".into(), json!("42"));
    extra.insert("by-user".into(), json!(true));
    extra.insert("outcome".into(), json!({"kw": "done"}));
    core.event("goal-done", None, Some(extra));
    let sh2 = sh.clone();
    let got = sh.wait_for(move || sh2.env().unwrap().eval_string("t", "@got").unwrap()).unwrap();
    assert_eq!(pr(&got), r#"["42" true :done]"#);
    assert!(core.has("before", "notify"));
    assert_eq!(core.notify_filter("done", None, "t", "b"), (String::new(), String::new(), false));
    assert!(core.as_any().downcast_ref::<ScriptHost>().is_some());
    let _ = h;
}
