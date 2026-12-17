use crate::{
    inflate::{Node, NodeStore},
    transport::Transport,
};
use serde_json::{json, Value};
use std::{
    io,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct System {
    pub reduced_motion: bool,
    pub color_scheme: String,
}
#[derive(Default)]
pub struct Config {
    pub url: String,
    pub sid: String,
    pub viewport: Option<(i32, i32)>,
    pub bar_height: f32,
    pub dpr: f32,
    pub system: System,
}
struct Pending {
    id: i64,
    event: String,
    value: Value,
    due: Instant,
}
/// Pump from the UI thread. Host schedules `next_deadline` and dials `connect_url`
/// when `reconnect_at` expires; no threads or blocking calls are required on wasm.
pub struct Session {
    pub config: Config,
    pub store: NodeStore,
    pub last_seq: i64,
    pub mounted: bool,
    pub ever_mounted: bool,
    pub denied: bool,
    pub file_cap: i64,
    pub reconnect_at: Option<Instant>,
    retry: Duration,
    connection: Option<Box<dyn Transport>>,
    generation: u64,
    pending: Vec<Pending>,
    idle_after: Duration,
    idle_due: Option<Instant>,
    idle: bool,
    resize_due: Option<Instant>,
    sent_dpr: f32,
    fullscreen: bool,
    unfocused: bool,
    hidden: bool,
}
impl Session {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            store: NodeStore::default(),
            last_seq: 0,
            mounted: false,
            ever_mounted: false,
            denied: false,
            file_cap: 0,
            reconnect_at: None,
            retry: Duration::from_millis(500),
            connection: None,
            generation: 0,
            pending: vec![],
            idle_after: Duration::ZERO,
            idle_due: None,
            idle: false,
            resize_due: None,
            sent_dpr: 0.,
            fullscreen: false,
            unfocused: false,
            hidden: false,
        }
    }
    pub fn connect_url(&self) -> Result<String, url::ParseError> {
        let mut u = url::Url::parse(&self.config.url)?;
        // Set rather than append so existing query values cannot override resume state.
        let mut pairs: Vec<(String, String)> = u
            .query_pairs()
            .filter(|(k, _)| {
                !matches!(
                    k.as_ref(),
                    "vw" | "vh" | "dpr" | "resume" | "seq" | "scheme" | "rm"
                )
            })
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        if let Some((w, h)) = self.config.viewport {
            let (w, h) = viewport(w, h, self.config.bar_height);
            pairs.extend([("vw".into(), w.to_string()), ("vh".into(), h.to_string())]);
        }
        if self.config.dpr > 0. {
            pairs.push(("dpr".into(), self.config.dpr.to_string()));
        }
        if !self.config.sid.is_empty() {
            pairs.extend([
                ("resume".into(), self.config.sid.clone()),
                ("seq".into(), self.last_seq.to_string()),
            ]);
        }
        if !self.config.system.color_scheme.is_empty() {
            pairs.extend([
                ("scheme".into(), self.config.system.color_scheme.clone()),
                (
                    "rm".into(),
                    if self.config.system.reduced_motion {
                        "1"
                    } else {
                        "0"
                    }
                    .into(),
                ),
            ]);
        }
        u.query_pairs_mut().clear().extend_pairs(pairs);
        Ok(u.into())
    }
    pub fn attach(&mut self, connection: Box<dyn Transport>) {
        if let Some(mut old) = self.connection.take() {
            let _ = old.close();
        }
        self.generation += 1;
        self.connection = Some(connection);
        self.sent_dpr = self.config.dpr;
        self.retry = Duration::from_millis(500);
        self.reconnect_at = None;
    }
    pub fn disconnected(&mut self, now: Instant) {
        if let Some(mut c) = self.connection.take() {
            let _ = c.close();
        }
        self.generation += 1;
        self.mounted = false;
        if !self.denied {
            self.reconnect_at = Some(now + self.retry);
            self.retry = (self.retry * 8 / 5).min(Duration::from_secs(8));
        }
    }
    /// All accepted mount/patch metadata and operations reach the adapter in wire order.
    /// Malformed JSON is skipped by the caller without replacing the connection.
    pub fn handle(&mut self, msg: &Value, now: Instant, dispatch: &mut impl FnMut(&Value)) {
        let t = msg["t"].as_str().unwrap_or("");
        if t == "denied" {
            self.denied = true;
            self.mounted = false;
            self.reconnect_at = None;
            dispatch(msg);
            return;
        }
        self.last_seq = msg["seq"].as_i64().unwrap_or(0);
        match t {
            "mount" => {
                if let Some(sid) = msg["sid"].as_str().filter(|s| !s.is_empty()) {
                    self.config.sid = sid.into();
                }
                self.file_cap = msg["fileCap"].as_i64().unwrap_or(0);
                self.set_idle(msg["idle"].as_u64().unwrap_or(0), now);
                self.store = NodeStore::default();
                if let Ok(root) = serde_json::from_value::<Node>(msg["root"].clone()) {
                    self.store.mount(root);
                    self.mounted = true;
                    self.ever_mounted = true;
                }
                dispatch(msg);
                if self.fullscreen {
                    let _ = self.event(0, "fullscreen", json!(true));
                }
                if self.unfocused {
                    let _ = self.event(0, "focus", json!(false));
                }
                if self.hidden {
                    let _ = self.event(0, "visible", json!(false));
                }
            }
            "resume" => {
                self.mounted = true;
                self.ever_mounted = true;
                dispatch(msg);
            }
            "patch" if self.mounted => {
                if let Some(ops) = msg["ops"].as_array() {
                    for op in ops {
                        self.apply_op(op, now);
                        dispatch(op);
                    }
                }
            }
            _ => {}
        }
    }
    fn apply_op(&mut self, op: &Value, now: Instant) {
        let id = op["id"].as_i64().unwrap_or(0);
        let parent = op["parent"].as_i64().unwrap_or(0);
        let index = op["index"].as_i64().unwrap_or(0);
        match op["op"].as_str().unwrap_or("") {
            "set" => {
                if let Some(p) = op["p"].as_object() {
                    self.store.set(id, p)
                }
            }
            "insert" => {
                if let Ok(node) = serde_json::from_value(op["node"].clone()) {
                    self.store.insert(parent, index, node)
                }
            }
            "remove" => self.store.remove(id),
            "move" => self.store.move_node(id, parent, index),
            "idle" => self.set_idle(op["after"].as_u64().unwrap_or(0), now),
            _ => {}
        }
    }
    fn write(&mut self, id: i64, event: &str, value: Value) -> io::Result<()> {
        let mut msg = json!({"t":"ev","id":id,"ev":event,"seq":self.last_seq});
        if !value.is_null() {
            msg["value"] = value;
        }
        self.write_json(&msg)
    }
    fn write_json(&mut self, msg: &Value) -> io::Result<()> {
        let data = serde_json::to_vec(msg)?;
        self.connection
            .as_mut()
            .ok_or(io::ErrorKind::NotConnected)?
            .send(&data)
    }
    pub fn event(&mut self, id: i64, event: &str, value: Value) -> io::Result<()> {
        let pending = std::mem::take(&mut self.pending);
        for p in pending {
            let _ = self.write(p.id, &p.event, p.value);
        }
        self.write(id, event, value)
    }
    pub fn debounce(&mut self, id: i64, event: &str, value: Value, delay: Duration, now: Instant) {
        if let Some(p) = self
            .pending
            .iter_mut()
            .find(|p| p.id == id && p.event == event)
        {
            p.value = value;
            p.due = now + delay;
        } else {
            self.pending.push(Pending {
                id,
                event: event.into(),
                value,
                due: now + delay,
            });
        }
    }
    pub fn request_generation(&self) -> u64 {
        self.generation
    }
    /// Capturing the generation before calling a platform request prevents stale replies.
    pub fn reply(&mut self, generation: u64, id: i64, value: Value, error: &str) -> io::Result<()> {
        if id == 0 || generation != self.generation {
            return Ok(());
        }
        let mut msg = json!({"t":"reply","id":id,"value":value});
        if !error.is_empty() {
            msg["err"] = error.into();
        }
        self.write_json(&msg)
    }
    pub fn set_idle(&mut self, ms: u64, now: Instant) {
        self.idle_after = Duration::from_millis(ms);
        self.idle = false;
        self.idle_due = if ms > 0 {
            Some(now + self.idle_after)
        } else {
            None
        };
    }
    pub fn note_input(&mut self, now: Instant) {
        if self.idle_due.is_some() {
            self.idle_due = Some(now + self.idle_after);
            if self.idle {
                self.idle = false;
                let _ = self.event(0, "idle", json!(false));
            }
        }
    }
    pub fn next_deadline(&self) -> Option<Instant> {
        self.pending
            .iter()
            .map(|p| p.due)
            .chain(self.idle_due.filter(|_| !self.idle))
            .chain(self.reconnect_at)
            .chain(self.resize_due)
            .min()
    }
    pub fn pump(&mut self, now: Instant, dispatch: &mut impl FnMut(&Value)) -> io::Result<()> {
        self.pump_dirty(now, dispatch).map(|_| ())
    }
    /// Nonblocking pump returning `true` if any inbound message was processed or timer fired.
    pub fn pump_dirty(
        &mut self,
        now: Instant,
        dispatch: &mut impl FnMut(&Value),
    ) -> io::Result<bool> {
        let mut dirty = false;
        loop {
            let result = match self.connection.as_mut() {
                Some(c) => c.receive(),
                None => break,
            };
            match result {
                Ok(Some(data)) => {
                    if let Ok(msg) = serde_json::from_slice(&data) {
                        self.handle(&msg, now, dispatch);
                        dirty = true;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    self.disconnected(now);
                    return Err(e);
                }
            }
        }
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].due <= now {
                let p = self.pending.remove(i);
                let _ = self.write(p.id, &p.event, p.value);
                dirty = true;
            } else {
                i += 1;
            }
        }
        if !self.idle && self.idle_due.is_some_and(|d| d <= now) {
            self.idle = true;
            let _ = self.event(0, "idle", json!(true));
            dirty = true;
        }
        if self.resize_due.is_some_and(|d| d <= now) {
            self.resize_due = None;
            if let Some((w, h)) = self.config.viewport {
                let (w, h) = viewport(w, h, self.config.bar_height);
                let mut value = json!({"w":w,"h":h});
                if self.config.dpr > 0. {
                    value["dpr"] = json!(self.config.dpr);
                    self.sent_dpr = self.config.dpr;
                }
                let _ = self.event(0, "resize", value);
                dirty = true;
            }
        }
        Ok(dirty)
    }
    /// Drain one raw JSON message from the attached transport without mutating session state.
    pub fn receive_message(&mut self) -> io::Result<Option<Value>> {
        loop {
            let result = match self.connection.as_mut() {
                Some(c) => c.receive(),
                None => return Ok(None),
            };
            match result {
                Ok(Some(data)) => {
                    if let Ok(msg) = serde_json::from_slice(&data) {
                        return Ok(Some(msg));
                    }
                }
                Ok(None) => return Ok(None),
                Err(e) => return Err(e),
            }
        }
    }
    /// Flush expired debounce, idle, and resize timers without reading from the transport.
    pub fn flush_timers(&mut self, now: Instant) -> bool {
        let mut dirty = false;
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].due <= now {
                let p = self.pending.remove(i);
                let _ = self.write(p.id, &p.event, p.value);
                dirty = true;
            } else {
                i += 1;
            }
        }
        if !self.idle && self.idle_due.is_some_and(|d| d <= now) {
            self.idle = true;
            let _ = self.event(0, "idle", json!(true));
            dirty = true;
        }
        if self.resize_due.is_some_and(|d| d <= now) {
            self.resize_due = None;
            if let Some((w, h)) = self.config.viewport {
                let (w, h) = viewport(w, h, self.config.bar_height);
                let mut value = json!({"w":w,"h":h});
                if self.config.dpr > 0. {
                    value["dpr"] = json!(self.config.dpr);
                    self.sent_dpr = self.config.dpr;
                }
                let _ = self.event(0, "resize", value);
                dirty = true;
            }
        }
        dirty
    }
    pub fn note_resize(&mut self, w: i32, h: i32, now: Instant) {
        self.config.viewport = Some((w, h));
        self.resize_due = Some(now + Duration::from_millis(250));
    }
    pub fn note_bar(&mut self, height: f32, now: Instant) {
        if self.config.bar_height != height {
            self.config.bar_height = height;
            if let Some((w, h)) = self.config.viewport {
                self.note_resize(w, h, now);
            }
        }
    }
    pub fn note_dpr(&mut self, dpr: f32, now: Instant) {
        self.config.dpr = dpr;
        if dpr != self.sent_dpr {
            if let Some((w, h)) = self.config.viewport {
                self.note_resize(w, h, now);
            }
        }
    }
    pub fn note_fullscreen(&mut self, on: bool) -> io::Result<()> {
        self.fullscreen = on;
        self.event(0, "fullscreen", json!(on))
    }
    pub fn note_focus(&mut self, focused: bool) -> io::Result<()> {
        let changed = self.unfocused == focused;
        self.unfocused = !focused;
        if changed {
            self.event(0, "focus", json!(focused))
        } else {
            Ok(())
        }
    }
    pub fn note_visible(&mut self, visible: bool) -> io::Result<()> {
        let changed = self.hidden == visible;
        self.hidden = !visible;
        if changed {
            self.event(0, "visible", json!(visible))
        } else {
            Ok(())
        }
    }
    pub fn note_system(&mut self, system: System) -> io::Result<()> {
        let changed = self.config.system != system;
        self.config.system = system;
        if changed {
            self.event(0,"system",json!({"rm":self.config.system.reduced_motion,"scheme":self.config.system.color_scheme}))
        } else {
            Ok(())
        }
    }
    pub fn ui_event(&mut self, event: crate::builder::UiEvent, now: Instant) -> io::Result<()> {
        match event.delivery {
            crate::builder::Delivery::Immediate => self.event(event.id, &event.event, event.value),
            crate::builder::Delivery::Debounce(delay) => {
                self.debounce(event.id, &event.event, event.value, delay, now);
                Ok(())
            }
            crate::builder::Delivery::LargePaste => {
                self.large_paste(event.id, event.value.as_str().unwrap_or(""))
            }
        }
    }
}
pub fn viewport(w: i32, h: i32, bar: f32) -> (i32, i32) {
    (w, ((h as f32 - bar) as i32).max(0))
}
pub fn openable_url(raw: &str) -> bool {
    url::Url::parse(raw).is_ok_and(|u| matches!(u.scheme(), "http" | "https" | "mailto"))
}
