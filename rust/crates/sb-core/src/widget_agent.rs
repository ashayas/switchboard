//! Port of widget_agent.go (plus the non-UI image storage/validation helpers of
//! image_widget.go), wired onto `sb_widget` and `Agent::{deliver,answer,clear_queued}`.
//!
//! Tool schema data (`widgetToolDef`, `widgetTriggers`, `sessionPrompt`) is also
//! mirrored in `sb-mcp::defs` (claimed by mcp in SB-PLAN.md); the agent methods
//! and widget lifecycle live here.

use crate::agent::{Agent, AgentInner};
use crate::gojson;
use crate::hub::Hub;
use crate::paste::megabytes;
use crate::start_guard::within;
use crate::types::{Entry, EntryKind, Meta, State};
use anyhow::{bail, Result};
use base64::Engine;
use sb_hosts::Ctx;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub use sb_widget::{
    event as widget_event, event_label, parse as parse_widget_value, replies as widget_replies,
    tool_result, Answer, Bar, Button, Buttons, Chart, Column, Field, Form, Image as WidgetImage,
    Item, KeyValue, Progress, Reply, Row, Series, Shader, Table, Widget, KINDS, MAX_BARS,
    MAX_BUTTONS, MAX_COLS, MAX_FIELDS, MAX_IDS, MAX_IMAGES_BYTES, MAX_IMAGE_BYTES, MAX_IMAGE_H,
    MAX_ITEMS, MAX_OPTIONS, MAX_POINTS, MAX_ROWS, MAX_SERIES, MAX_SHADER_H, MAX_UNIFORM,
    MIN_IMAGE_H, MIN_SHADER_H,
};

// ---------------------------------------------------------------- constants (widget_agent.go)

pub const WIDGET_TOOL: &str = "show_widget";
pub const WIDGET_TOOL_FULL: &str = "mcp__switchboard__show_widget";

pub const WIDGET_TRIGGERS: &str = concat!(
    "Use show_widget on your own, without waiting to be asked. ",
    "Show a table for any result with several rows of the same fields, such as files changed, test results, findings or timings, instead of writing a markdown table. ",
    "Show progress for work with more than about three steps, and as each step finishes call show_widget again with the same id to update it in place. ",
    "Show a chart for numbers compared across items or over time. ",
    "Show a keyvalue list for a short status summary at the end of a turn. ",
    "Show an image when you have a screenshot, a before and after pair, or a GIF of a UI change, instead of describing what it looks like. ",
    "Still write your answer in prose; the widget goes alongside it, not instead of it. ",
    "Ask the user questions with AskUserQuestion, never with a buttons or form widget."
);

/// Go `widget.Parse(map[string]any)`.
pub fn parse_widget(args: &Map<String, Value>) -> Result<Widget> {
    sb_widget::parse(&Value::Object(args.clone()))
}

/// Serialize a `Widget` into `Entry.widget: Option<Value>`, preserving loaded
/// `image.{data, typ, w, h}` metadata in `_`-prefixed fields while `Entry.widget`
/// remains a JSON `Value`.
pub fn widget_to_value(w: &Widget) -> Value {
    let mut v = serde_json::to_value(w).expect("widget serializes");
    if let Some(im) = &w.image {
        if let Some(obj) = v.get_mut("image").and_then(Value::as_object_mut) {
            if !im.data.is_empty() {
                obj.insert(
                    "_data".into(),
                    Value::String(base64::engine::general_purpose::STANDARD.encode(&im.data)),
                );
            }
            if !im.typ.is_empty() {
                obj.insert("_type".into(), Value::String(im.typ.clone()));
            }
            if im.w != 0 {
                obj.insert("_w".into(), Value::from(im.w));
            }
            if im.h != 0 {
                obj.insert("_h".into(), Value::from(im.h));
            }
        }
    }
    v
}

/// Deserialize a `Widget` back out of `Entry.widget: Option<Value>`, restoring
/// loaded `image.{data, typ, w, h}` if present.
pub fn widget_from_value(v: &Value) -> Option<Widget> {
    let mut w: Widget = serde_json::from_value(v.clone()).ok()?;
    if let (Some(im), Some(obj)) = (&mut w.image, v.get("image").and_then(Value::as_object)) {
        if let Some(b64) = obj.get("_data").and_then(Value::as_str) {
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                im.data = bytes;
            }
        }
        if let Some(t) = obj.get("_type").and_then(Value::as_str) {
            im.typ = t.to_string();
        }
        if let Some(px) = obj.get("_w").and_then(Value::as_i64) {
            im.w = px as i32;
        }
        if let Some(px) = obj.get("_h").and_then(Value::as_i64) {
            im.h = px as i32;
        }
    }
    Some(w)
}

pub fn answer_to_value(ans: &Answer) -> Value {
    serde_json::to_value(ans).expect("answer serializes")
}

pub fn answer_from_value(v: &Value) -> Option<Answer> {
    serde_json::from_value(v.clone()).ok()
}

// ---------------------------------------------------------------- image_widget.go (non-UI)

/// Go `imageStoreDir`.
pub fn image_store_dir(h: Option<&Hub>, id: &str) -> String {
    let Some(h) = h else { return String::new() };
    if h.path.is_empty() || id.is_empty() {
        return String::new();
    }
    let parent = Path::new(&h.path).parent().unwrap_or_else(|| Path::new(""));
    parent.join("widget-images").join(id).to_string_lossy().into_owned()
}

/// Go `imageRoots`.
pub fn image_roots(m: &Meta, store: &str) -> Vec<String> {
    let mut roots = vec![
        m.cwd.clone(),
        m.worktree.clone(),
        std::env::temp_dir().to_string_lossy().into_owned(),
        store.to_string(),
    ];
    if !cfg!(windows) {
        roots.push("/tmp".into());
    }
    roots.retain(|r| !r.is_empty());
    roots
}

/// Go `readImageWithin`.
pub fn read_image_within(im: &mut WidgetImage, roots: &[String]) -> Result<()> {
    for r in roots {
        if within(r, &im.path) {
            return im.read();
        }
    }
    bail!(
        "image: {} is outside the folders this session can show images from: {}",
        im.path,
        roots.join(", ")
    );
}

/// Go `storeWidgetImage`.
pub fn store_widget_image(dir: &str, w: &Widget) {
    if dir.is_empty() {
        return;
    }
    let p = PathBuf::from(dir).join(&w.id);
    let Some(im) = &w.image else {
        let _ = std::fs::remove_file(p);
        return;
    };
    if let Err(e) = std::fs::create_dir_all(dir) {
        eprintln!("save widget image: {e}");
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    if let Err(e) = std::fs::write(&p, &im.data) {
        eprintln!("save widget image: {e}");
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
}

/// Go `loadWidgetImage`.
pub fn load_widget_image(dir: &str, roots: &[String], w: &mut Widget) -> Result<()> {
    let Some(im) = &mut w.image else { return Ok(()) };
    if !dir.is_empty() {
        if let Ok(data) = std::fs::read(Path::new(dir).join(&w.id)) {
            if im.load(data).is_ok() {
                return Ok(());
            }
        }
    }
    read_image_within(im, roots)
}

/// Go `readRemoteImage`.
pub fn read_remote_image(h: Option<&Hub>, m: &Meta, im: &mut WidgetImage) -> Result<()> {
    let Some(host) = h.and_then(|hub| hub.hosts().host_for(&m.host)) else {
        bail!("image: host {} is not available", m.host);
    };
    let ctx = Ctx::background().with_timeout(Duration::from_secs(60));
    let info = host.info(&ctx).map_err(|e| anyhow::anyhow!("image: {e}"))?;
    let real = |p: &str| -> String {
        host.real_path(&ctx, p)
            .ok()
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| crate::place::clean_path(p))
    };
    let target = real(&im.path);
    let roots: Vec<String> = [m.cwd.as_str(), m.worktree.as_str(), info.temp.as_str(), "/tmp"]
        .into_iter()
        .filter(|r| !r.is_empty())
        .map(String::from)
        .collect();
    let ok = roots.iter().any(|r| {
        let rr = real(r);
        target == rr || target.starts_with(&format!("{}/", rr.trim_end_matches('/')))
    });
    if !ok {
        bail!(
            "image: {} is outside the folders this session can show images from on {}: {}",
            im.path,
            m.host,
            roots.join(", ")
        );
    }
    let st = host.stat(&ctx, &target).map_err(|e| anyhow::anyhow!("image: {e}"))?;
    if st.dir {
        bail!("image: {} is a folder", im.path);
    }
    if st.size > MAX_IMAGE_BYTES as i64 {
        bail!(
            "image: {} is too large to show; images up to {} MB can be shown",
            im.path,
            MAX_IMAGE_BYTES >> 20
        );
    }
    let data = host
        .read_file(&ctx, &target, (MAX_IMAGE_BYTES + 1) as i64)
        .map_err(|e| anyhow::anyhow!("image: {e}"))?;
    im.load(data).map_err(|e| anyhow::anyhow!("image: {} {e}", im.path))
}

// ---------------------------------------------------------------- Agent & AgentInner methods (widget_agent.go)

impl Agent {
    /// Go `Agent.ShowWidget`.
    pub fn show_widget(self: &Arc<Self>, args: &Map<String, Value>) -> Result<String> {
        let mut w = parse_widget(args)?;
        let hub = self.hub();
        if let Some(im) = &mut w.image {
            let (m, roots) = {
                let i = self.mu.lock();
                let m = i.meta.clone();
                let roots = image_roots(&m, &image_store_dir(hub.as_deref(), &m.id));
                (m, roots)
            };
            if m.host.is_empty() {
                read_image_within(im, &roots)?;
            } else {
                read_remote_image(hub.as_deref(), &m, im)?;
            }
        }
        let (res, dir) = {
            let mut i = self.mu.lock();
            let res = i.put_widget(&mut w, true)?;
            let dir = image_store_dir(hub.as_deref(), &i.meta.id);
            (res, dir)
        };
        store_widget_image(&dir, &w);
        self.changed();
        Ok(res)
    }

    /// Locks the widget answer and queues its event; returns whether `send_from("", "")`
    /// should run now (Go's `!hold` in `AnswerWidget`).
    pub fn queue_widget_answer(self: &Arc<Self>, id: &str, ans: Answer) -> bool {
        let hold = {
            let mut i = self.mu.lock();
            if !i.has_widget(id) {
                return false;
            }
            let idx = i.widgets.as_ref().unwrap()[id];
            if i.entries[idx].answer.is_some() {
                return false;
            }
            let Some(w) = i.entries[idx].widget.as_ref().and_then(widget_from_value) else {
                return false;
            };
            if !i.set_answer(id, Some(&ans)) {
                return false;
            }
            let ev = widget_event(&w, &ans);
            i.enqueue(&ev, "widget");
            i.busy() || i.editing != 0 || i.state == State::NeedsYou
        };
        self.changed();
        !hold
    }

    /// Go `Agent.AnswerWidget`.
    pub fn answer_widget(self: &Arc<Self>, id: &str, ans: Answer) {
        if self.queue_widget_answer(id, ans) {
            self.send_from("", "");
        }
    }
}

impl AgentInner {
    /// Go `Agent.hasWidget` (with `a.mu` held).
    pub fn has_widget(&self, id: &str) -> bool {
        let Some(ws) = &self.widgets else { return false };
        ws.get(id)
            .is_some_and(|&i| i < self.entries.len() && self.entries[i].kind == EntryKind::Widget)
    }

    /// Go `Agent.imageBytes` (with `a.mu` held).
    pub fn image_bytes(&self, except: &str) -> usize {
        let Some(ws) = &self.widgets else { return 0 };
        let mut n = 0;
        for (id, &i) in ws {
            if id == except || i >= self.entries.len() {
                continue;
            }
            let e = &self.entries[i];
            if e.kind == EntryKind::Widget {
                if let Some(w) = e.widget.as_ref().and_then(widget_from_value) {
                    if let Some(im) = w.image {
                        n += im.data.len();
                    }
                }
            }
        }
        n
    }

    /// Go `Agent.checkImageRoom` (with `a.mu` held).
    pub fn check_image_room(&self, w: &Widget) -> Result<()> {
        let Some(im) = &w.image else { return Ok(()) };
        let used = self.image_bytes(&w.id);
        if used + im.data.len() > MAX_IMAGES_BYTES {
            bail!(
                "this conversation's images take {}, and this one would pass the {} MB limit; replace an earlier image by its id instead",
                megabytes(used),
                MAX_IMAGES_BYTES >> 20
            );
        }
        Ok(())
    }

    /// Go `Agent.putWidget` (with `a.mu` held). Updates `w.id` when it was empty.
    pub fn put_widget(&mut self, w: &mut Widget, check: bool) -> Result<String> {
        if self.widgets.is_none() {
            self.widgets = Some(HashMap::new());
        }
        if w.id.is_empty() {
            let mut n = self.widgets.as_ref().unwrap().len() + 1;
            loop {
                let id = format!("w{n}");
                if !self.has_widget(&id) {
                    w.id = id;
                    break;
                }
                n += 1;
            }
        }
        if self.has_widget(&w.id) {
            let idx = self.widgets.as_ref().unwrap()[&w.id];
            if check && self.entries[idx].answer.is_some() {
                bail!("widget {} was answered, so it cannot change; show a new widget with another id", w.id);
            }
            if check {
                self.check_image_room(w)?;
            }
            let e = &mut self.entries[idx];
            e.widget = Some(widget_to_value(w));
            e.answer = None;
            e.tool = w.kind.clone();
            e.rev += 1;
            return Ok(format!("updated {}", w.id));
        }
        if check {
            self.check_image_room(w)?;
        }
        if check && self.widgets.as_ref().unwrap().len() >= MAX_IDS {
            bail!("this conversation already has {MAX_IDS} widgets, the limit; update one by its id instead");
        }
        let idx = self.add_entry(Entry {
            kind: EntryKind::Widget,
            tool: w.kind.clone(),
            text: w.title.clone(),
            widget: Some(widget_to_value(w)),
            ..Default::default()
        });
        self.widgets.as_mut().unwrap().insert(w.id.clone(), idx);
        Ok(format!("shown {}", w.id))
    }

    /// Go `Agent.setAnswer` (with `a.mu` held).
    pub fn set_answer(&mut self, id: &str, ans: Option<&Answer>) -> bool {
        if !self.has_widget(id) {
            return false;
        }
        let idx = self.widgets.as_ref().unwrap()[id];
        let Some(w) = self.entries[idx].widget.as_ref().and_then(widget_from_value) else {
            return false;
        };
        if !w.interactive() {
            return false;
        }
        self.entries[idx].answer = ans.map(answer_to_value);
        self.entries[idx].rev += 1;
        true
    }

    /// Go `Agent.unanswerWidgets` (with `a.mu` held).
    pub fn unanswer_widgets(&mut self, text: &str) {
        let (rs, _) = widget_replies(text);
        for r in rs {
            self.set_answer(&r.id, None);
        }
    }

    /// Go `Agent.replayWidgetReplies` (with `a.mu` held).
    pub fn replay_widget_replies(&mut self, text: &str) -> String {
        let (rs, rest) = widget_replies(text);
        for r in rs {
            self.set_answer(&r.id, Some(&r.answer));
        }
        rest
    }

    /// Go `Agent.widgetUse` (with `a.mu` held).
    pub fn widget_use(&mut self, id: &str, input: Map<String, Value>) {
        self.widget_uses.insert(id.to_string(), input);
        self.activity = "Showing a widget".into();
        self.live();
    }

    /// Go `Agent.widgetResult` (with `a.mu` held).
    pub fn widget_result(&mut self, hub: Option<&Hub>, id: &str, text: &str, failed: bool) -> bool {
        let Some(input) = self.widget_uses.remove(id) else {
            return false;
        };
        if self.state == State::Working {
            self.activity = "Thinking".into();
        }
        if !self.replaying || failed {
            return true;
        }
        let Some(wid) = tool_result(text) else {
            return true;
        };
        if let Ok(mut w) = parse_widget(&input) {
            w.id = wid;
            let dir = image_store_dir(hub, &self.meta.id);
            let roots = if self.meta.host.is_empty() { image_roots(&self.meta, &dir) } else { Vec::new() };
            if w.image.is_some() && load_widget_image(&dir, &roots, &mut w).is_err() {
                return true;
            }
            let _ = self.put_widget(&mut w, false);
        }
        true
    }
}

/// Go `widgetSummary`.
pub fn widget_summary(e: &Entry) -> String {
    let Some(w) = e.widget.as_ref().and_then(widget_from_value) else {
        return String::new();
    };
    let mut s = format!("{} {}", w.kind, w.id);
    if !w.title.is_empty() {
        s.push_str(": ");
        s.push_str(&w.title);
    }
    if let Some(ans) = e.answer.as_ref().and_then(answer_from_value) {
        let b = String::from_utf8(gojson::marshal(&ans).unwrap_or_default()).unwrap_or_default();
        s.push_str(", answered ");
        s.push_str(&b);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::Proc;
    use crate::traits::{AgentRef, Driver};
    use crate::types::{Image, Pending};
    use parking_lot::Mutex;
    use std::any::Any;
    use std::collections::BTreeMap;

    fn args(js: &str) -> Map<String, Value> {
        serde_json::from_str::<Value>(js).unwrap().as_object().unwrap().clone()
    }

    struct StubDriver {
        sent: Mutex<Vec<String>>,
    }
    impl StubDriver {
        fn new() -> Arc<Self> {
            Arc::new(StubDriver { sent: Mutex::new(Vec::new()) })
        }
        fn delivered(&self) -> Vec<String> {
            self.sent.lock().clone()
        }
    }
    impl Driver for StubDriver {
        fn launch(&self, _a: &AgentRef) -> anyhow::Result<Arc<Proc>> {
            Ok(Arc::new(Proc::new("")))
        }
        fn send(&self, _a: &AgentRef, text: &str, _imgs: &[Image]) -> anyhow::Result<()> {
            self.sent.lock().push(text.to_string());
            Ok(())
        }
        fn interrupt(&self, _a: &AgentRef) {}
        fn answer(&self, _a: &AgentRef, _p: &Arc<Pending>, _al: bool, _alw: bool, _an: &BTreeMap<String, String>, _r: &str) {}
        fn set_mode(&self, _a: &AgentRef, _m: &str) {}
        fn set_effort(&self, _a: &AgentRef, _e: &str) {}
        fn history(&self, _a: &AgentRef) {}
        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    fn stub_agent() -> (Arc<Agent>, Arc<StubDriver>) {
        let a = Agent::detached(Meta { id: "arthur".into(), title: "Arthur".into(), cwd: "/tmp".into(), ..Default::default() });
        let d = StubDriver::new();
        a.set_driver(d.clone());
        (a, d)
    }

    fn busy_agent() -> (Arc<Agent>, Arc<StubDriver>) {
        let (a, d) = stub_agent();
        a.send("Work");
        wait_for(|| !d.delivered().is_empty(), "initial message delivered");
        a.mu.lock().state = State::Working;
        (a, d)
    }

    fn end_turn(a: &Arc<Agent>) {
        a.event(|i| {
            i.turn_end(a, "");
            true
        });
    }

    fn wait_for(mut cond: impl FnMut() -> bool, what: &str) {
        for _ in 0..400 {
            if cond() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for {what}");
    }

    fn user_texts(s: &crate::Snapshot) -> Vec<String> {
        s.entries
            .iter()
            .filter(|e| e.kind == EntryKind::User)
            .map(|e| e.text.clone())
            .collect()
    }

    fn sample_png(w: u32, h: u32) -> Vec<u8> {
        crate::sprite::encode_png(w, h, &vec![255u8; (w * h * 4) as usize])
    }

    // ---- widget_test.go

    #[test]
    fn a_widget_is_replaced_by_id_and_locks_once_answered() {
        let (a, d) = stub_agent();
        let res = a
            .show_widget(&args(r#"{"id":"ship","kind":"buttons","buttons":{"buttons":[{"label":"Ship it"},{"label":"Hold"}]}}"#))
            .unwrap();
        assert_eq!(res, "shown ship");
        let res = a
            .show_widget(&args(r#"{"id":"ship","kind":"buttons","title":"Release 42","buttons":{"buttons":[{"label":"Ship it"}]}}"#))
            .unwrap();
        assert_eq!(res, "updated ship");
        let s = a.snapshot();
        assert_eq!(s.entries.len(), 1);
        assert_eq!(widget_from_value(s.entries[0].widget.as_ref().unwrap()).unwrap().title, "Release 42");

        a.answer_widget("ship", Answer { clicked: "Ship it".into(), ..Default::default() });
        a.answer_widget("ship", Answer { clicked: "Ship it".into(), ..Default::default() });
        wait_for(|| d.delivered().len() == 1, "widget click delivered");
        let s = a.snapshot();
        assert_eq!(
            d.delivered(),
            vec![r#"<switchboard-widget id="ship" kind="buttons">{"clicked":"Ship it"}</switchboard-widget>"#]
        );
        assert!(user_texts(&s).is_empty(), "the click showed as a You row: {:?}", user_texts(&s));
        let ans = answer_from_value(s.entries[0].answer.as_ref().unwrap()).unwrap();
        assert_eq!(ans.clicked, "Ship it");
        assert!(s.meta.checkpoints.is_empty(), "a click took checkpoints");

        let err = a
            .show_widget(&args(r#"{"id":"ship","kind":"progress","progress":{"bars":[{"label":"a","value":0.5}]}}"#))
            .unwrap_err();
        assert!(err.to_string().contains("answered"), "replacing an answered widget gave {err}");
    }

    #[test]
    fn a_conversation_holds_at_most_fifty_widgets() {
        let (a, _) = stub_agent();
        let kv = r#"{"kind":"keyvalue","keyvalue":{"items":[{"key":"answer","value":"42"}]}}"#;
        for i in 0..MAX_IDS {
            let res = a.show_widget(&args(kv)).unwrap();
            assert_eq!(res, format!("shown w{}", i + 1));
        }
        assert!(a.show_widget(&args(kv)).is_err(), "a 51st widget was shown");
        let res = a.show_widget(&args(&format!(r#"{{"id":"w7",{}"#, &kv[1..]))).unwrap();
        assert_eq!(res, "updated w7");
    }

    #[test]
    fn a_click_during_a_permission_prompt_waits_and_never_denies_it() {
        let (a, d) = busy_agent();
        a.show_widget(&args(
            r#"{"id":"env","kind":"form","form":{"fields":[{"name":"env","label":"Env","kind":"choice","options":["dev","prod"]}]}}"#,
        ))
        .unwrap();
        a.event(|i| {
            i.ask(&a, Arc::new(Pending { req_id: "towel".into(), tool: "Bash".into(), ..Default::default() }));
            true
        });
        a.answer_widget("env", Answer { values: HashMap::from([("env".into(), "prod".into())]), ..Default::default() });
        let s = a.snapshot();
        assert_eq!(s.state, State::NeedsYou);
        assert_eq!(s.pending.len(), 1);
        assert_eq!(s.queued.len(), 1);
        assert_eq!(s.queued[0].from, "widget");

        a.answer("towel", true, false, &BTreeMap::new());
        end_turn(&a);
        wait_for(|| d.delivered().len() == 2, "the held click was delivered");
        assert!(
            d.delivered()[1].contains(r#"{"values":{"env":"prod"}}"#),
            "after the turn the agent got {:?}",
            d.delivered()[1]
        );
        assert_eq!(user_texts(&a.snapshot()).len(), 1, "You rows: {:?}", user_texts(&a.snapshot()));
    }

    #[test]
    fn clearing_a_pending_click_makes_the_widget_answerable_again() {
        let (a, _) = busy_agent();
        a.show_widget(&args(r#"{"id":"go","kind":"buttons","buttons":{"buttons":[{"label":"Go"}]}}"#)).unwrap();
        a.answer_widget("go", Answer { clicked: "Go".into(), ..Default::default() });
        let s = a.snapshot();
        assert_eq!(s.queued.len(), 1);
        assert!(a.begin_edit(s.queued[0].id).is_none(), "a pending click opened for editing");
        a.clear_queued(s.queued[0].id);
        assert!(a.snapshot().entries[1].answer.is_none(), "the widget stayed answered after its click was cleared");
    }

    #[test]
    fn widgets_and_answers_come_back_from_the_claude_transcript() {
        let h = Hub::new(BTreeMap::new(), "");
        let a = Agent::new(
            Arc::downgrade(&h),
            Meta { id: "marvin".into(), title: "Marvin".into(), cwd: "/tmp/heart-of-gold".into(), ..Default::default() },
        );
        {
            let mut i = a.mu.lock();
            i.replaying = true;
            i.add_entry(Entry { kind: EntryKind::User, text: "Pick a planet".into(), ..Default::default() });

            i.widget_use("t1", args(r#"{"kind":"buttons","buttons":{"buttons":[{"label":"Magrathea"},{"label":"Earth"}]}}"#));
            assert!(i.widget_result(Some(&h), "t1", "shown w1", false));

            i.widget_use("t2", args(r#"{"id":"eta","kind":"progress","progress":{"bars":[{"label":"Build","value":0.2}]}}"#));
            assert!(i.widget_result(Some(&h), "t2", "shown eta", false));

            i.widget_use("t3", args(r#"{"id":"eta","kind":"progress","progress":{"bars":[{"label":"Build","value":0.9}]}}"#));
            assert!(i.widget_result(Some(&h), "t3", "updated eta", false));

            i.widget_use("t4", args(r#"{"kind":"table"}"#));
            assert!(i.widget_result(Some(&h), "t4", "kind table needs a table object", true));

            let rest = i.replay_widget_replies(
                "<switchboard-widget id=\"w1\" kind=\"buttons\">{\"clicked\":\"Earth\"}</switchboard-widget>\n\nAnd hurry",
            );
            if !rest.is_empty() {
                i.add_entry(Entry { kind: EntryKind::User, text: rest, ..Default::default() });
            }
            i.replaying = false;
        }

        let s = a.snapshot();
        let widgets: Vec<&Entry> = s.entries.iter().filter(|e| e.kind == EntryKind::Widget).collect();
        assert!(s.entries.iter().all(|e| e.kind != EntryKind::Tool), "a widget call showed as a tool row");
        assert_eq!(widgets.len(), 2, "got {} widgets", widgets.len());
        let ans = answer_from_value(widgets[0].answer.as_ref().unwrap()).unwrap();
        assert_eq!(ans.clicked, "Earth");
        let w1 = widget_from_value(widgets[1].widget.as_ref().unwrap()).unwrap();
        assert_eq!(w1.progress.unwrap().bars[0].value, 0.9);
        assert_eq!(user_texts(&s), vec!["Pick a planet", "And hurry"]);
        assert!(a.show_widget(&args(r#"{"id":"w1","kind":"buttons","buttons":{"buttons":[{"label":"Again"}]}}"#)).is_err());
    }

    // ---- widget/widget_test.go

    #[test]
    fn show_widget_refuses_input_outside_the_schema_and_limits() {
        let rows = vec![r#"{"cells":["x"]}"#; MAX_ROWS + 1].join(",");
        let cases = [
            ("unknown kind", r#"{"kind":"iframe"}"#.to_string()),
            ("missing block", r#"{"kind":"table"}"#.to_string()),
            ("bad id", r#"{"id":"Deploy!","kind":"keyvalue","keyvalue":{"items":[{"key":"a","value":"b"}]}}"#.to_string()),
            ("hex tone", r##"{"kind":"keyvalue","keyvalue":{"items":[{"key":"a","value":"b","tone":"#ff0000"}]}}"##.to_string()),
            ("too many rows", format!(r#"{{"kind":"table","table":{{"columns":[{{"title":"a"}}],"rows":[{rows}]}}}}"#)),
            ("more cells than cols", r#"{"kind":"table","table":{"columns":[{"title":"a"}],"rows":[{"cells":["1","2"]}]}}"#.to_string()),
            ("progress over one", r#"{"kind":"progress","progress":{"bars":[{"label":"a","value":1.5}]}}"#.to_string()),
            ("seven buttons", r#"{"kind":"buttons","buttons":{"buttons":[{"label":"1"},{"label":"2"},{"label":"3"},{"label":"4"},{"label":"5"},{"label":"6"},{"label":"7"}]}}"#.to_string()),
            ("duplicate buttons", r#"{"kind":"buttons","buttons":{"buttons":[{"label":"Go"},{"label":"Go"}]}}"#.to_string()),
            ("choice default missing", r#"{"kind":"form","form":{"fields":[{"name":"env","label":"Env","kind":"choice","options":["dev"],"default":"prod"}]}}"#.to_string()),
            ("checkbox field", r#"{"kind":"form","form":{"fields":[{"name":"ok","label":"OK","kind":"checkbox"}]}}"#.to_string()),
            ("series lengths differ", r#"{"kind":"chart","chart":{"type":"line","series":[{"values":[1,2]},{"values":[1]}]}}"#.to_string()),
            ("three series", r#"{"kind":"chart","chart":{"type":"bar","series":[{"values":[1]},{"values":[1]},{"values":[1]}]}}"#.to_string()),
            ("image without a path", r#"{"kind":"image","image":{"caption":"Magrathea"}}"#.to_string()),
            ("relative image path", r#"{"kind":"image","image":{"path":"shots/magrathea.png"}}"#.to_string()),
            ("image too short", r#"{"kind":"image","image":{"path":"/tmp/magrathea.png","max_height":4}}"#.to_string()),
            ("image too tall", r#"{"kind":"image","image":{"path":"/tmp/magrathea.png","max_height":4200}}"#.to_string()),
        ];
        for (name, js) in cases {
            assert!(parse_widget(&args(&js)).is_err(), "{name} was accepted");
        }
        let big = format!(r#"{{"kind":"keyvalue","keyvalue":{{"items":[{{"key":"a","value":"{}"}}]}}}}"#, "x".repeat(64 << 10));
        let err = parse_widget(&args(&big)).unwrap_err().to_string();
        assert!(err.contains("64 KB"), "a widget over 64 KB gave {err}");

        let w = parse_widget(&args(&format!(
            r#"{{"kind":"table","table":{{"columns":[{{"title":"a"}},{{"title":"b"}}],"rows":[{{"cells":["{}"]}}]}}}}"#,
            "y".repeat(300)
        )))
        .unwrap();
        let cells = &w.table.unwrap().rows[0].cells;
        assert_eq!(cells.len(), 2);
        assert_eq!(cells[0].chars().count(), 200);
        assert!(cells[0].ends_with('…'));
    }

    #[test]
    fn shader_widget_refuses_preprocessor_lines() {
        let body = "vec4 effect(vec2 uv) { return vec4(uv, 0.0, 1.0); }";
        let shader = |frag: String| {
            let mut m = Map::new();
            m.insert("kind".into(), "shader".into());
            m.insert("shader".into(), serde_json::json!({"frag": frag}));
            m
        };
        for (name, frag) in [
            ("a define", format!("#define A 1.0\n{body}")),
            ("an indented one", format!("{body}\n  \t#define A 1.0")),
            ("after a bare CR", format!("{body}\r#pragma optimize(off)")),
            ("a nested expander", format!("#define A 1.0+1.0\n#define B A+A\n{body}")),
        ] {
            assert!(parse_widget(&shader(frag)).is_err(), "{name} was accepted");
        }
        parse_widget(&shader(format!("// tint #ff8800\n{body}"))).unwrap();
    }

    #[test]
    fn image_widget_validates_roots_stores_copy_and_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let state_path = dir.path().join("state.json").to_string_lossy().into_owned();
        let h = Hub::new(BTreeMap::new(), &state_path);
        let work = tempfile::tempdir().unwrap();
        let shot = work.path().join("shot.png");
        std::fs::write(&shot, sample_png(16, 12)).unwrap();

        let a = Agent::new(
            Arc::downgrade(&h),
            Meta { id: "trillian".into(), title: "Trillian".into(), cwd: work.path().to_string_lossy().into_owned(), ..Default::default() },
        );
        let js = serde_json::json!({"id": "shot", "kind": "image", "title": "After", "image": {"path": shot.to_string_lossy()}}).to_string();
        assert_eq!(a.show_widget(&args(&js)).unwrap(), "shown shot");
        let w = widget_from_value(a.snapshot().entries[0].widget.as_ref().unwrap()).unwrap();
        let im = w.image.as_ref().unwrap();
        assert_eq!((im.typ.as_str(), im.w, im.h), ("image/png", 16, 12));

        // Stored copy survives deletion of the source file and replays cleanly.
        std::fs::remove_file(&shot).unwrap();
        let a2 = Agent::new(Arc::downgrade(&h), a.meta());
        {
            let mut i = a2.mu.lock();
            i.replaying = true;
            i.widget_use("t1", args(&js));
            assert!(i.widget_result(Some(&h), "t1", "shown shot", false));
        }
        let w2 = widget_from_value(a2.snapshot().entries[0].widget.as_ref().unwrap()).unwrap();
        assert_eq!((w2.image.as_ref().unwrap().w, w2.image.as_ref().unwrap().h), (16, 12));

        // Outside allowed roots is rejected.
        let outside = std::path::PathBuf::from("/etc/hosts");
        let bad = serde_json::json!({"kind": "image", "image": {"path": outside.to_string_lossy()}}).to_string();
        let err = a.show_widget(&args(&bad)).unwrap_err().to_string();
        assert!(err.contains("outside"), "{err}");
    }

    #[test]
    fn widget_summary_and_event_label_match_go() {
        let (a, _) = stub_agent();
        a.show_widget(&args(r#"{"id":"ship","kind":"buttons","title":"Release","buttons":{"buttons":[{"label":"Go"}]}}"#)).unwrap();
        assert_eq!(widget_summary(&a.snapshot().entries[0]), "buttons ship: Release");
        a.queue_widget_answer("ship", Answer { clicked: "Go".into(), ..Default::default() });
        assert_eq!(widget_summary(&a.snapshot().entries[0]), r#"buttons ship: Release, answered {"clicked":"Go"}"#);
        assert_eq!(event_label(&a.snapshot().queued[0].text), "Clicked “Go”");
        assert_eq!(event_label(r#"<switchboard-widget id="f" kind="form">{"values":{"a":"1"}}</switchboard-widget>"#), "Submitted a form");
        assert_eq!(event_label("plain text"), "plain text");
        assert_eq!(tool_result("shown w1").as_deref(), Some("w1"));
        assert_eq!(tool_result("updated eta").as_deref(), Some("eta"));
        assert_eq!(tool_result("error"), None);
    }
}
