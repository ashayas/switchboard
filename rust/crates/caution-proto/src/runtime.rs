//! Full UI-wired protocol runtime (`UiSession`): connects `Session` + `Inflater<UiAdapter<CautionWidgets>>`
//! to `caution-ui`, `caution-text` font loading/barriers, platform hooks, startup/banner UI,
//! nonblocking dirty-flag pumping, and frame/input hooks for `caution-client`.
use crate::{
    builder::{Id, Inflater},
    filedrop::DropFile,
    session::{Config, Session, System},
    transport::{Transport, WakeFn},
    ui_adapter::UiAdapter,
    widgets::CautionWidgets,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use caution_gfx::{self as gfx, DisplayList, FontOpts};
use caution_text::{FontFile, Registry};
use caution_ui::{
    theme::{self, TokenRef},
    widgets::{ColorRef, Label, Panel, Shadow},
    Anchors, Callback, Core, Key, Motion, SemanticNode, TextState, Ui, WidgetId,
};
use caution_wire::{ClientRequest, Request, Window, REPLY_UNSUPPORTED};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{json, Value};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    io,
    rc::Rc,
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};

pub const FONT_WAIT: Duration = Duration::from_secs(3);
pub const START_WAIT: Duration = Duration::from_secs(2);
const NOTICE_DUR: Duration = Duration::from_secs(4);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MenuSpec {
    pub title: String,
    pub items: Vec<MenuItem>,
    pub app: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MenuItem {
    pub id: i32,
    pub title: String,
    pub key: String,
    pub sep: bool,
    pub items: Vec<MenuItem>,
    pub checked: bool,
    pub disabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StatusSpan {
    pub text: String,
    pub tone: String,
}

fn de_base64<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
    let opt = Option::<String>::deserialize(d)?;
    match opt {
        Some(s) if !s.is_empty() => STANDARD.decode(s).map_err(serde::de::Error::custom),
        _ => Ok(Vec::new()),
    }
}

fn ser_base64<S: Serializer>(bytes: &Vec<u8>, s: S) -> Result<S::Ok, S::Error> {
    if bytes.is_empty() {
        s.serialize_none()
    } else {
        s.serialize_str(&STANDARD.encode(bytes))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StatusSpec {
    pub title: String,
    pub spans: Vec<StatusSpan>,
    pub size: f64,
    pub items: Vec<MenuItem>,
    #[serde(default, deserialize_with = "de_base64", serialize_with = "ser_base64")]
    pub image: Vec<u8>,
    pub template: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontSpec {
    pub family: String,
    pub srcs: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontDefaults {
    pub ui: String,
    pub mono: String,
    pub fallback: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ResourceSpec {
    pub images: Vec<String>,
    pub sounds: Vec<String>,
    pub fonts: Vec<FontSpec>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeySpec {
    pub id: i32,
    pub key: String,
}

/// Order menus identically to Go `MenubarSpec`: `app == true` menus first, then the rest.
pub fn order_menus(menus: &[MenuSpec]) -> Vec<MenuSpec> {
    let mut out = Vec::with_capacity(menus.len());
    for app in [true, false] {
        for m in menus {
            if m.app == app {
                out.push(m.clone());
            }
        }
    }
    out
}

/// Convert wire `MenuSpec` list to `caution_ui::menubar::MenuSpec` (Go `proto.MenubarSpec`).
pub fn menubar_spec(menus: &[MenuSpec]) -> Vec<caution_ui::menubar::MenuSpec> {
    fn conv(items: &[MenuItem]) -> Vec<caution_ui::menubar::MenuItemSpec> {
        items
            .iter()
            .map(|it| caution_ui::menubar::MenuItemSpec {
                id: it.id,
                title: it.title.as_str().into(),
                key: it.key.as_str().into(),
                sep: it.sep,
                items: conv(&it.items),
                checked: it.checked,
                disabled: it.disabled,
            })
            .collect()
    }
    order_menus(menus)
        .into_iter()
        .map(|m| caution_ui::menubar::MenuSpec {
            title: m.title.as_str().into(),
            items: conv(&m.items),
        })
        .collect()
}

pub type ReplyFn = Box<dyn FnOnce(Value, &str) + Send>;
pub type FetchFn = Arc<dyn Fn(&str) -> Result<Vec<u8>, String> + Send + Sync>;

/// Host / platform callbacks consumed by `UiSession` (mirror of Go `proto.Config` hooks).
#[derive(Default)]
pub struct Hooks {
    pub title: String,
    pub local: bool,
    pub wake: Option<WakeFn>,
    pub on_mount: Option<Box<dyn FnMut(&str)>>,
    pub on_bundle: Option<Box<dyn FnMut(&str)>>,
    pub set_menu: Option<Box<dyn FnMut(&mut Ui, Vec<MenuSpec>)>>,
    pub set_status: Option<Box<dyn FnMut(Option<StatusSpec>)>>,
    pub window: Option<Box<dyn FnMut(Window)>>,
    pub set_title: Option<Box<dyn FnMut(&str)>>,
    pub preload: Option<Box<dyn FnMut(&str)>>,
    pub preload_sound: Option<Box<dyn FnMut(&str)>>,
    pub play: Option<Box<dyn FnMut(&str, bool)>>,
    pub stop: Option<Box<dyn FnMut(&str)>>,
    pub set_cookie: Option<Box<dyn FnMut(&str)>>,
    pub fonts: Option<Registry>,
    pub fetch: Option<FetchFn>,
    pub request: Option<Box<dyn FnMut(ClientRequest, ReplyFn)>>,
}

struct FontResult {
    family: String,
    src: String,
    result: Result<FontFile, String>,
}

struct PendingReply {
    generation: u64,
    id: i64,
    value: Value,
    err: String,
}

/// Full client protocol runtime owning `Session`, `Inflater<UiAdapter<CautionWidgets>>`,
/// font loading/barriers, startup/banner state, and platform hooks.
pub struct UiSession {
    pub session: Session,
    pub inflater: Inflater<UiAdapter<CautionWidgets>>,
    title: String,
    local: bool,
    wake: Option<WakeFn>,
    on_mount: Option<Box<dyn FnMut(&str)>>,
    on_bundle: Option<Box<dyn FnMut(&str)>>,
    set_menu: Option<Box<dyn FnMut(&mut Ui, Vec<MenuSpec>)>>,
    set_status: Option<Box<dyn FnMut(Option<StatusSpec>)>>,
    window: Option<Box<dyn FnMut(Window)>>,
    set_title: Option<Box<dyn FnMut(&str)>>,
    preload: Option<Box<dyn FnMut(&str)>>,
    preload_sound: Option<Box<dyn FnMut(&str)>>,
    play: Option<Rc<RefCell<Box<dyn FnMut(&str, bool)>>>>,
    stop: Option<Box<dyn FnMut(&str)>>,
    set_cookie: Option<Box<dyn FnMut(&str)>>,
    fonts: Option<Registry>,
    fetch: Option<FetchFn>,
    request: Option<Box<dyn FnMut(ClientRequest, ReplyFn)>>,

    dirty: Rc<Cell<bool>>,
    global_events: Rc<RefCell<Vec<(i64, String, Value)>>>,
    input_seen: Rc<Cell<bool>>,

    font_srcs: HashSet<(String, String)>,
    fonts_loading: usize,
    held: Option<Vec<Value>>,
    hold_due: Option<Instant>,
    waited: bool,
    font_tx: mpsc::Sender<FontResult>,
    font_rx: mpsc::Receiver<FontResult>,

    reply_tx: mpsc::Sender<PendingReply>,
    reply_rx: mpsc::Receiver<PendingReply>,

    start_due: Option<Instant>,
    start_done: bool,
    slow_start: bool,
    dial_err: String,

    notice_due: Option<Instant>,
    notice_banner: Option<WidgetId>,
    notice_prev: Option<WidgetId>,

    status_root: Option<WidgetId>,
}

impl UiSession {
    pub fn new(mut ui: Ui, config: Config, hooks: Hooks) -> Self {
        let dirty = Rc::new(Cell::new(false));
        let global_events: Rc<RefCell<Vec<(i64, String, Value)>>> =
            Rc::new(RefCell::new(Vec::new()));
        let input_seen = Rc::new(Cell::new(false));

        {
            let dirty_cb = dirty.clone();
            let wake_cb = hooks.wake.clone();
            ui.on_invalidate = Some(Box::new(move || {
                dirty_cb.set(true);
                if let Some(w) = &wake_cb {
                    w();
                }
            }));
        }
        {
            let evs = global_events.clone();
            ui.on_aux = Some(Rc::new(move |_: &mut Ui, button: i32| {
                evs.borrow_mut().push((0, "aux".into(), json!(button)));
            }));
        }
        {
            let seen = input_seen.clone();
            ui.on_input = Some(Rc::new(move |_: &mut Ui| {
                seen.set(true);
            }) as Callback);
        }
        let play = hooks.play.map(|f| Rc::new(RefCell::new(f)));
        if let Some(p) = &play {
            let p = p.clone();
            ui.play_sound = Some(Box::new(move |src: &str| {
                (p.borrow_mut())(src, false);
            }));
        }
        ui.set_system_reduced_motion(config.system.reduced_motion);
        if config.dpr > 0.0 {
            ui.note_dpr(config.dpr);
        }

        let (font_tx, font_rx) = mpsc::channel();
        let (reply_tx, reply_rx) = mpsc::channel();

        Self {
            session: Session::new(config),
            inflater: Inflater::new(UiAdapter::new(ui, CautionWidgets::new())),
            title: hooks.title,
            local: hooks.local,
            wake: hooks.wake,
            on_mount: hooks.on_mount,
            on_bundle: hooks.on_bundle,
            set_menu: hooks.set_menu,
            set_status: hooks.set_status,
            window: hooks.window,
            set_title: hooks.set_title,
            preload: hooks.preload,
            preload_sound: hooks.preload_sound,
            play,
            stop: hooks.stop,
            set_cookie: hooks.set_cookie,
            fonts: hooks.fonts,
            fetch: hooks.fetch,
            request: hooks.request,
            dirty,
            global_events,
            input_seen,
            font_srcs: HashSet::new(),
            fonts_loading: 0,
            held: None,
            hold_due: None,
            waited: false,
            font_tx,
            font_rx,
            reply_tx,
            reply_rx,
            start_due: None,
            start_done: false,
            slow_start: false,
            dial_err: String::new(),
            notice_due: None,
            notice_banner: None,
            notice_prev: None,
            status_root: None,
        }
    }

    /// Arm the 2-second startup status timer (matching Go `NewSession`).
    pub fn start_connect_timer(&mut self, now: Instant) {
        if !self.start_done {
            self.start_due = Some(now + START_WAIT);
        }
    }

    pub fn ui(&self) -> &Ui {
        &self.inflater.builder.ui
    }

    pub fn ui_mut(&mut self) -> &mut Ui {
        &mut self.inflater.builder.ui
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    pub fn widget_id(&self, wire_id: Id) -> Option<WidgetId> {
        self.inflater.builder.by_id.get(&wire_id).copied()
    }

    pub fn wire_id(&self, widget: WidgetId) -> Option<Id> {
        self.inflater.builder.wire_id(widget)
    }

    pub fn mounted(&self) -> bool {
        self.session.ever_mounted
    }

    pub fn fonts_loading(&self) -> usize {
        self.fonts_loading
    }

    pub fn dirty(&self) -> bool {
        self.dirty.get()
    }

    pub fn mark_dirty(&self) {
        self.dirty.set(true);
    }

    pub fn connect_url(&self) -> Result<String, url::ParseError> {
        self.session.connect_url()
    }

    pub fn attach(&mut self, connection: Box<dyn Transport>) {
        self.session.attach(connection);
    }

    pub fn on_bad_url(&mut self) {
        self.end_start();
        let msg = format!("bad url: {}", self.session.config.url);
        self.show_status(&msg);
    }

    pub fn disconnected(&mut self, now: Instant) {
        self.session.disconnected(now);
        if self.session.denied {
            return;
        }
        if self.session.ever_mounted {
            self.show_banner("Connection lost. Reconnecting…");
        } else {
            self.dial_err = format!(
                "server unreachable at {} - retrying",
                self.session.config.url
            );
            if self.slow_start {
                let line = self.start_line();
                self.show_status(&line);
            }
        }
    }

    /// Manually deliver fetched font bytes (for wasm or custom async fetchers).
    pub fn deliver_font(&mut self, family: &str, src: &str, data: Result<Vec<u8>, String>) {
        let parsed = data.and_then(|bytes| {
            caution_text::parse_font(bytes).map_err(|e| e.0)
        });
        let _ = self.font_tx.send(FontResult {
            family: family.to_string(),
            src: src.to_string(),
            result: parsed,
        });
        if let Some(w) = &self.wake {
            w();
        }
    }

    /// Next deadline across protocol timers, font barrier, startup status, and notice pill.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.session
            .next_deadline()
            .into_iter()
            .chain(self.hold_due)
            .chain(self.start_due)
            .chain(self.notice_due)
            .min()
    }

    /// Shortest wait combining UI animations/blinks (`ui.tick_in()`) and protocol deadlines.
    pub fn next_wait(&self, now: Instant) -> Option<Duration> {
        let ui_tick = self.ui().tick_in();
        let proto_wait = self
            .next_deadline()
            .map(|d| d.saturating_duration_since(now));
        match (ui_tick, proto_wait) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Nonblocking pump: drains transport messages, async font loads, async request replies,
    /// UI callback events, and expired timers. Returns `Ok(dirty)` indicating whether a redraw
    /// is needed.
    pub fn pump(&mut self, now: Instant) -> io::Result<bool> {
        let mut any_work = self.dirty.get();

        // 1. Drain completed async request replies.
        while let Ok(rep) = self.reply_rx.try_recv() {
            let _ = self
                .session
                .reply(rep.generation, rep.id, rep.value, &rep.err);
        }

        // 2. Drain completed font loads.
        while let Ok(fr) = self.font_rx.try_recv() {
            self.fonts_loading = self.fonts_loading.saturating_sub(1);
            match fr.result {
                Ok(file) => {
                    if let Some(reg) = &self.fonts {
                        reg.add(&fr.family, file);
                    }
                    self.inflater.builder.ui.remeasure();
                    self.dirty.set(true);
                    any_work = true;
                }
                Err(e) => {
                    eprintln!("caution: font {:?} failed: {}", fr.src, e);
                }
            }
            if self.fonts_loading == 0 {
                if self.release_held(now) {
                    any_work = true;
                }
            }
        }

        // 3. Release font barrier if the 3s deadline elapsed.
        if self.hold_due.is_some_and(|d| d <= now) {
            if self.release_held(now) {
                any_work = true;
            }
        }

        // 4. Drain inbound transport messages.
        loop {
            match self.session.receive_message() {
                Ok(Some(msg)) => {
                    self.handle_message(&msg, now);
                    any_work = true;
                }
                Ok(None) => break,
                Err(e) => {
                    self.disconnected(now);
                    self.dirty.set(true);
                    return Err(e);
                }
            }
        }

        // 5. Startup slow-start status (2s) and notice pill expiration (4s).
        if self.start_due.is_some_and(|d| d <= now) {
            self.start_due = None;
            if !self.start_done {
                self.slow_start = true;
                let line = self.start_line();
                self.show_status(&line);
                any_work = true;
            }
        }
        if self.notice_due.is_some_and(|d| d <= now) {
            self.notice_due = None;
            if let Some(n) = self.notice_banner.take() {
                if self.inflater.builder.ui.banner == Some(n) {
                    self.inflater.builder.ui.banner = self.notice_prev.take();
                    self.inflater.builder.ui.remove(n);
                    self.inflater.builder.ui.invalidate_all();
                    any_work = true;
                } else {
                    self.inflater.builder.ui.remove(n);
                    self.notice_prev = None;
                }
            }
        }

        // 6. Flush UI callback events, global key/aux events, and input activity.
        self.flush_events(now);

        // 7. Flush expired debounce, idle, and resize timers.
        if self.session.flush_timers(now) {
            any_work = true;
        }

        Ok(any_work || self.dirty.get())
    }

    /// Deliver any queued UI widget callbacks, global key/aux events, and input pings to `Session`.
    pub fn flush_events(&mut self, now: Instant) {
        if self.input_seen.replace(false) {
            self.session.note_input(now);
        }
        let globals = std::mem::take(&mut *self.global_events.borrow_mut());
        for (id, ev, val) in globals {
            let _ = self.session.event(id, &ev, val);
        }
        let events = self.inflater.builder.take_events();
        for ev in events {
            if let Some(ui_ev) = self.inflater.event(ev.id, &ev.event, &ev.args) {
                let _ = self.session.ui_event(ui_ev, now);
            }
        }
    }

    /// Process a decoded server message (mount / resume / patch / denied), honoring the font barrier.
    pub fn handle_message(&mut self, msg: &Value, now: Instant) {
        let t = msg["t"].as_str().unwrap_or("");
        if t == "denied" {
            self.session.handle(msg, now, &mut |_| {});
            self.end_start();
            self.hide_banner();
            self.show_status("access denied");
            return;
        }
        if let Some(held) = &mut self.held {
            held.push(msg.clone());
            return;
        }
        if t == "mount" {
            if let Some(res) = msg.get("resources").filter(|v| !v.is_null()) {
                if let Ok(spec) = serde_json::from_value::<ResourceSpec>(res.clone()) {
                    self.load_fonts(&spec.fonts);
                }
            }
            if !self.waited && self.fonts_loading > 0 {
                self.waited = true;
                self.held = Some(vec![msg.clone()]);
                self.hold_due = Some(now + FONT_WAIT);
                return;
            }
        }

        let mut dispatched: Vec<Value> = Vec::new();
        self.session.handle(msg, now, &mut |v| {
            dispatched.push(v.clone());
        });

        match t {
            "mount" => {
                self.apply_mount(msg, now);
                self.dirty.set(true);
            }
            "resume" => {
                self.end_start();
                self.hide_banner();
                self.dirty.set(true);
            }
            "patch" => {
                let mut full = false;
                for op in &dispatched {
                    if self.apply_patch_op(op, now) {
                        full = true;
                    }
                }
                if full {
                    self.inflater.builder.ui.invalidate_all();
                }
                if !dispatched.is_empty() {
                    self.dirty.set(true);
                }
            }
            _ => {}
        }
    }

    fn release_held(&mut self, now: Instant) -> bool {
        let Some(held) = self.held.take() else {
            return false;
        };
        self.hold_due = None;
        for msg in held {
            self.handle_message(&msg, now);
        }
        true
    }

    fn apply_mount(&mut self, msg: &Value, now: Instant) {
        if let Some(theme_obj) = msg.get("theme").and_then(Value::as_object) {
            let pairs: Vec<(&str, &str)> = theme_obj
                .iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.as_str(), s)))
                .collect();
            theme::apply_theme(pairs);
        }
        if let Some(metrics_obj) = msg.get("metrics").and_then(Value::as_object) {
            let pairs: Vec<(&str, f64)> = metrics_obj
                .iter()
                .filter_map(|(k, v)| v.as_f64().map(|n| (k.as_str(), n)))
                .collect();
            self.inflater.builder.ui.apply_metrics(pairs);
        }
        if let Some(sounds_obj) = msg.get("sounds").and_then(Value::as_object) {
            let tokens: HashMap<String, String> = sounds_obj
                .iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect();
            self.apply_sounds(tokens);
        }
        if let Some(stop) = &mut self.stop {
            stop("");
        }
        if let Some(loops) = msg.get("loops").and_then(Value::as_array) {
            if let Some(play) = &self.play {
                let mut play = play.borrow_mut();
                for src in loops.iter().filter_map(Value::as_str) {
                    play(src, true);
                }
            }
        }
        if let Some(menu_val) = msg.get("menu").filter(|v| !v.is_null()) {
            if let Ok(menus) = serde_json::from_value::<Vec<MenuSpec>>(menu_val.clone()) {
                self.apply_menu(menus, now);
            }
        }
        if let Some(set_status) = &mut self.set_status {
            let spec = msg
                .get("status")
                .filter(|v| !v.is_null())
                .and_then(|v| serde_json::from_value::<StatusSpec>(v.clone()).ok());
            set_status(spec);
        }
        if msg["closeIntercept"].as_bool().unwrap_or(false) {
            if let Some(w) = &mut self.window {
                w(Window::InterceptClose);
            }
        }
        if let Some(title) = msg["title"].as_str().filter(|s| !s.is_empty()) {
            if let Some(set_title) = &mut self.set_title {
                set_title(title);
            }
        }
        if let Some(keys_val) = msg.get("keys").filter(|v| !v.is_null()) {
            if let Ok(keys) = serde_json::from_value::<Vec<KeySpec>>(keys_val.clone()) {
                self.apply_keys(&keys);
            }
        }
        self.inflater
            .builder
            .ui
            .set_motion(parse_motion(msg["motion"].as_str().unwrap_or("")));
        self.apply_request(ClientRequest {
            kind: Request::Badge,
            text: msg["badge"].as_str().unwrap_or("").to_string(),
            ..Default::default()
        });
        if let Some(cookies) = msg.get("cookies").and_then(Value::as_array) {
            if let Some(set_cookie) = &mut self.set_cookie {
                for c in cookies.iter().filter_map(Value::as_str) {
                    set_cookie(c);
                }
            }
        }
        if let Some(res_val) = msg.get("resources").filter(|v| !v.is_null()) {
            if let Ok(res) = serde_json::from_value::<ResourceSpec>(res_val.clone()) {
                self.apply_resources(&res);
            }
        }
        let defaults = msg
            .get("fonts")
            .filter(|v| !v.is_null())
            .and_then(|v| serde_json::from_value::<FontDefaults>(v.clone()).ok())
            .unwrap_or_default();
        self.set_fonts(&defaults);

        if msg.get("root").is_some_and(|v| v.is_object()) {
            self.clear_status_root();
            self.inflater.dispatch(msg);
            self.end_start();
            self.hide_banner();
            let sid = msg["sid"].as_str().unwrap_or("");
            if let Some(on_mount) = &mut self.on_mount {
                on_mount(sid);
            }
            if let Some(bundle) = msg["bundle"].as_str().filter(|s| !s.is_empty()) {
                if let Some(on_bundle) = &mut self.on_bundle {
                    on_bundle(bundle);
                }
            }
        }
    }

    /// Apply a single patch op to the UI and platform hooks. Returns `true` if `InvalidateAll` is needed.
    pub fn apply_patch_op(&mut self, op: &Value, now: Instant) -> bool {
        let kind = op["op"].as_str().unwrap_or("");
        match kind {
            "set" | "cmd" | "rows" => {
                let replies = self.inflater.dispatch(op);
                for ev in replies {
                    let _ = self.session.ui_event(ev, now);
                }
                false
            }
            "insert" | "remove" | "move" => {
                let replies = self.inflater.dispatch(op);
                for ev in replies {
                    let _ = self.session.ui_event(ev, now);
                }
                true
            }
            "theme" => {
                if let Some(tokens) = op.get("tokens").and_then(Value::as_object) {
                    let pairs: Vec<(&str, &str)> = tokens
                        .iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.as_str(), s)))
                        .collect();
                    self.inflater.builder.ui.animate_theme(pairs);
                }
                false
            }
            "metrics" => {
                if let Some(tokens) = op.get("metrics").and_then(Value::as_object) {
                    let pairs: Vec<(&str, f64)> = tokens
                        .iter()
                        .filter_map(|(k, v)| v.as_f64().map(|n| (k.as_str(), n)))
                        .collect();
                    self.inflater.builder.ui.apply_metrics(pairs);
                }
                false
            }
            "menu" => {
                let menus = op
                    .get("menu")
                    .filter(|v| !v.is_null())
                    .and_then(|v| serde_json::from_value::<Vec<MenuSpec>>(v.clone()).ok())
                    .unwrap_or_default();
                self.apply_menu(menus, now);
                true
            }
            "status" => {
                if let Some(set_status) = &mut self.set_status {
                    let spec = op
                        .get("status")
                        .filter(|v| !v.is_null())
                        .and_then(|v| serde_json::from_value::<StatusSpec>(v.clone()).ok());
                    set_status(spec);
                }
                false
            }
            "window" => {
                if let Some(w) = &mut self.window {
                    let cmd: Window = serde_json::from_value(op["value"].clone())
                        .unwrap_or_default();
                    w(cmd);
                }
                false
            }
            "title" => {
                if let Some(set_title) = &mut self.set_title {
                    set_title(op["title"].as_str().unwrap_or(""));
                }
                false
            }
            "keys" => {
                let keys = op
                    .get("keys")
                    .filter(|v| !v.is_null())
                    .and_then(|v| serde_json::from_value::<Vec<KeySpec>>(v.clone()).ok())
                    .unwrap_or_default();
                self.apply_keys(&keys);
                false
            }
            "motion" => {
                self.inflater
                    .builder
                    .ui
                    .set_motion(parse_motion(op["motion"].as_str().unwrap_or("")));
                false
            }
            "cookie" => {
                if let Some(set_cookie) = &mut self.set_cookie {
                    set_cookie(op["cookie"].as_str().unwrap_or(""));
                }
                false
            }
            "clipboard" => {
                let text = op["text"].as_str().unwrap_or("");
                if let Some(cb) = &mut self.inflater.builder.ui.write_clipboard {
                    cb(text);
                }
                false
            }
            "save" => {
                let name = op["name"].as_str().unwrap_or("");
                if let Some(raw) = op["data"].as_str() {
                    if let Ok(bytes) = STANDARD.decode(raw) {
                        if let Some(cb) = &mut self.inflater.builder.ui.save_file {
                            cb(name, &bytes);
                        }
                    }
                }
                false
            }
            "request" => {
                if let Some(req_val) = op.get("req").filter(|v| !v.is_null()) {
                    if let Ok(req) = serde_json::from_value::<ClientRequest>(req_val.clone()) {
                        self.apply_request(req);
                    }
                }
                false
            }
            "resource" => {
                let res = ResourceSpec {
                    images: op
                        .get("images")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    sounds: op
                        .get("sounds")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                    fonts: op
                        .get("fonts")
                        .filter(|v| !v.is_null())
                        .and_then(|v| serde_json::from_value::<Vec<FontSpec>>(v.clone()).ok())
                        .unwrap_or_default(),
                };
                self.apply_resources(&res);
                false
            }
            "fonts" => {
                let defaults = FontDefaults {
                    ui: op["ui"].as_str().unwrap_or("").to_string(),
                    mono: op["mono"].as_str().unwrap_or("").to_string(),
                    fallback: op
                        .get("fallback")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default(),
                };
                self.set_fonts(&defaults);
                false
            }
            "play" => {
                if let Some(play) = &self.play {
                    let src = op["src"].as_str().unwrap_or("");
                    let looping = op["loop"].as_bool().unwrap_or(false);
                    (play.borrow_mut())(src, looping);
                }
                false
            }
            "stop" => {
                if let Some(stop) = &mut self.stop {
                    stop(op["src"].as_str().unwrap_or(""));
                }
                false
            }
            "sounds" => {
                let tokens = op
                    .get("tokens")
                    .and_then(Value::as_object)
                    .map(|m| {
                        m.iter()
                            .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                            .collect()
                    })
                    .unwrap_or_default();
                self.apply_sounds(tokens);
                false
            }
            _ => false,
        }
    }

    fn apply_keys(&mut self, keys: &[KeySpec]) {
        let mut map = HashMap::with_capacity(keys.len());
        for k in keys {
            map.insert(k.key.clone(), k.id);
        }
        let ui = &mut self.inflater.builder.ui;
        ui.key_combos = map;
        let evs = self.global_events.clone();
        ui.on_key_combo = Some(Rc::new(move |_: &mut Ui, id: i32| {
            evs.borrow_mut().push((0, "key".into(), json!(id)));
        }));
    }

    fn apply_sounds(&mut self, tokens: HashMap<String, String>) {
        if let Some(preload) = &mut self.preload_sound {
            for src in tokens.values() {
                preload(src);
            }
        }
        self.inflater.builder.ui.set_sounds(tokens);
    }

    fn apply_menu(&mut self, menus: Vec<MenuSpec>, now: Instant) {
        let Some(set_menu) = &mut self.set_menu else {
            return;
        };
        let had = self.inflater.builder.ui.menubar.is_some();
        set_menu(&mut self.inflater.builder.ui, menus);
        let has = self.inflater.builder.ui.menubar.is_some();
        if had != has {
            let bar = if has { caution_ui::menubar_h() } else { 0.0 };
            self.session.note_bar(bar, now);
        }
    }

    fn apply_resources(&mut self, res: &ResourceSpec) {
        if let Some(preload) = &mut self.preload {
            for src in &res.images {
                preload(src);
            }
        }
        if let Some(preload_sound) = &mut self.preload_sound {
            for src in &res.sounds {
                preload_sound(src);
            }
        }
        self.load_fonts(&res.fonts);
    }

    fn set_fonts(&mut self, defaults: &FontDefaults) {
        let Some(reg) = &self.fonts else {
            return;
        };
        let gen = reg.gen();
        reg.set_defaults(&defaults.ui, &defaults.mono, &defaults.fallback);
        if reg.gen() != gen {
            self.inflater.builder.ui.remeasure();
            self.dirty.set(true);
        }
    }

    fn load_fonts(&mut self, specs: &[FontSpec]) {
        for spec in specs {
            for src in &spec.srcs {
                self.load_font(&spec.family, src);
            }
        }
    }

    fn load_font(&mut self, family: &str, src: &str) {
        if self.fonts.is_none() {
            return;
        }
        let key = (family.to_string(), src.to_string());
        if !self.font_srcs.insert(key) {
            return;
        }
        self.fonts_loading += 1;
        let tx = self.font_tx.clone();
        let wake = self.wake.clone();
        let family_owned = family.to_string();
        let src_owned = src.to_string();

        if src.starts_with("data:") {
            let parsed = caution_wire::data_uri(src)
                .and_then(|bytes| caution_text::parse_font(bytes).map_err(|e| e.0));
            let _ = tx.send(FontResult {
                family: family_owned,
                src: src_owned,
                result: parsed,
            });
            if let Some(w) = wake {
                w();
            }
            return;
        }

        let Some(fetch) = self.fetch.clone() else {
            let _ = tx.send(FontResult {
                family: family_owned,
                src: src_owned,
                result: Err("no fetcher configured".to_string()),
            });
            if let Some(w) = wake {
                w();
            }
            return;
        };

        #[cfg(not(target_arch = "wasm32"))]
        {
            std::thread::spawn(move || {
                let parsed = fetch(&src_owned)
                    .and_then(|bytes| caution_text::parse_font(bytes).map_err(|e| e.0));
                let _ = tx.send(FontResult {
                    family: family_owned,
                    src: src_owned,
                    result: parsed,
                });
                if let Some(w) = wake {
                    w();
                }
            });
        }
        #[cfg(target_arch = "wasm32")]
        {
            let parsed = fetch(&src_owned)
                .and_then(|bytes| caution_text::parse_font(bytes).map_err(|e| e.0));
            let _ = tx.send(FontResult {
                family: family_owned,
                src: src_owned,
                result: parsed,
            });
            if let Some(w) = wake {
                w();
            }
        }
    }

    fn apply_request(&mut self, req: ClientRequest) {
        let gen = self.session.request_generation();
        let id = req.id;
        if let Some(handler) = &mut self.request {
            let tx = self.reply_tx.clone();
            let wake = self.wake.clone();
            let reply: ReplyFn = Box::new(move |value: Value, err: &str| {
                if id == 0 {
                    return;
                }
                let _ = tx.send(PendingReply {
                    generation: gen,
                    id,
                    value,
                    err: err.to_string(),
                });
                if let Some(w) = wake {
                    w();
                }
            });
            handler(req, reply);
        } else if id != 0 {
            let _ = self.session.reply(gen, id, Value::Null, REPLY_UNSUPPORTED);
        }
    }

    // -----------------------------------------------------------------------
    // Status card / banner / notice UI (mirroring Go session.go)

    fn end_start(&mut self) {
        self.start_done = true;
        self.start_due = None;
    }

    fn start_line(&self) -> String {
        if !self.dial_err.is_empty() {
            return self.dial_err.clone();
        }
        if self.local {
            return "Starting…".to_string();
        }
        let host = url::Url::parse(&self.session.config.url)
            .ok()
            .and_then(|u| {
                u.host_str().map(|h| match u.port() {
                    Some(p) => format!("{h}:{p}"),
                    None => h.to_string(),
                })
            })
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| self.session.config.url.clone());
        format!("Connecting to {host}…")
    }

    fn clear_status_root(&mut self) {
        if let Some(old) = self.status_root.take() {
            if self.inflater.builder.ui.root == Some(old) {
                self.inflater.builder.ui.root = None;
            }
            self.inflater.builder.ui.remove(old);
        }
    }

    pub fn show_status(&mut self, text: &str) {
        self.clear_status_root();
        let ui = &mut self.inflater.builder.ui;
        let root = ui.create(Panel::new());
        let mut card = Panel::new();
        card.bg = Some(ColorRef::Token(TokenRef::parse("panelAlt")));
        card.border_color = Some(ColorRef::Token(TokenRef::parse("edgeSoft")));
        card.radius = gfx::Corners::all(12.0);
        let mut card_core = Core::default();
        card_core.anchors = Some(Anchors {
            center_x: Some(0.0),
            center_y: Some(-40.0),
            ..Default::default()
        });
        card_core.width = Some(560.0);
        card_core.height = Some(120.0);
        let card_id = ui.create_with(card, card_core);
        ui.add(root, card_id);

        let name = if self.title.is_empty() {
            "caution"
        } else {
            &self.title
        };
        let title = Label::new(
            name,
            gfx::new_font(
                18.0,
                FontOpts {
                    weight: 600,
                    ..Default::default()
                },
            ),
            None,
        );
        let mut title_core = Core::default();
        title_core.anchors = Some(Anchors {
            left: Some(24.0),
            top: Some(24.0),
            ..Default::default()
        });
        let title_id = ui.create_with(title, title_core);
        ui.add(card_id, title_id);

        let mut detail = Label::new(
            text,
            gfx::new_font(13.0, FontOpts::default()),
            Some(ColorRef::Token(TokenRef::parse("inkDim"))),
        );
        detail.selectable = true;
        let mut detail_core = Core::default();
        detail_core.anchors = Some(Anchors {
            left: Some(24.0),
            top: Some(58.0),
            ..Default::default()
        });
        let detail_id = ui.create_with(detail, detail_core);
        ui.add(card_id, detail_id);

        ui.set_root(root);
        self.status_root = Some(root);
        self.dirty.set(true);
    }

    fn pill(&mut self, text: &str) -> WidgetId {
        let ui = &mut self.inflater.builder.ui;
        let f = gfx::new_font(
            12.0,
            FontOpts {
                weight: 500,
                ..Default::default()
            },
        );
        let m = ui.measure(&f, text);
        const PAD_L: f32 = 12.0;
        const DOT: f32 = 8.0;
        const GAP: f32 = 8.0;
        const PAD_R: f32 = 14.0;
        let root = ui.create(Panel::new());

        let mut pill = Panel::new();
        pill.bg = Some(ColorRef::Token(TokenRef::parse("panelAlt")));
        pill.radius = gfx::Corners::all(15.0);
        pill.border_color = Some(ColorRef::Token(TokenRef::parse("edge")));
        pill.drop_shadow = Some(Shadow {
            blur: 14.0,
            color: gfx::with_alpha(gfx::Color::rgba(0.0, 0.0, 0.0, 1.0), 0.4),
            dx: 0.0,
            dy: 3.0,
        });
        let mut pill_core = Core::default();
        pill_core.width = Some((PAD_L + DOT + GAP + m.width + PAD_R).ceil());
        pill_core.height = Some(30.0);
        pill_core.anchors = Some(Anchors {
            center_x: Some(0.0),
            top: Some(10.0),
            ..Default::default()
        });
        let pill_id = ui.create_with(pill, pill_core);
        ui.add(root, pill_id);

        let mut dot_w = Panel::new();
        dot_w.radius = gfx::Corners::all(DOT / 2.0);
        dot_w.bg = Some(ColorRef::Token(TokenRef::parse("accent")));
        let mut dot_core = Core::default();
        dot_core.width = Some(DOT);
        dot_core.height = Some(DOT);
        dot_core.anchors = Some(Anchors {
            left: Some(PAD_L),
            center_y: Some(0.0),
            ..Default::default()
        });
        let dot_id = ui.create_with(dot_w, dot_core);
        ui.add(pill_id, dot_id);

        let label = Label::new(
            text,
            f,
            Some(ColorRef::Token(TokenRef::parse("inkDim"))),
        );
        let mut label_core = Core::default();
        label_core.anchors = Some(Anchors {
            left: Some(PAD_L + DOT + GAP),
            center_y: Some(0.0),
            ..Default::default()
        });
        let label_id = ui.create_with(label, label_core);
        ui.add(pill_id, label_id);
        root
    }

    pub fn show_banner(&mut self, text: &str) {
        let b = self.pill(text);
        if let Some(old) = self.inflater.builder.ui.banner.replace(b) {
            self.inflater.builder.ui.remove(old);
        }
        self.inflater.builder.ui.invalidate_all();
        self.dirty.set(true);
    }

    pub fn hide_banner(&mut self) {
        if let Some(old) = self.inflater.builder.ui.banner.take() {
            self.inflater.builder.ui.remove(old);
            self.inflater.builder.ui.invalidate_all();
            self.dirty.set(true);
        }
    }

    pub fn notice(&mut self, text: &str, now: Instant) {
        let prev = self.inflater.builder.ui.banner;
        let n = self.pill(text);
        self.inflater.builder.ui.banner = Some(n);
        self.inflater.builder.ui.invalidate_all();
        self.notice_prev = prev;
        self.notice_banner = Some(n);
        self.notice_due = Some(now + NOTICE_DUR);
        self.dirty.set(true);
    }

    // -----------------------------------------------------------------------
    // Frame-building & logical input hooks for `caution-client`

    pub fn build_frame(&mut self, w: f32, h: f32) -> &DisplayList {
        self.dirty.set(false);
        self.inflater.builder.ui.build_frame(w, h)
    }

    pub fn frame(&self) -> &DisplayList {
        self.inflater.builder.ui.frame()
    }

    pub fn prev_frame(&self) -> Option<&DisplayList> {
        self.inflater.builder.ui.prev_frame()
    }

    pub fn tick_in(&self) -> Option<Duration> {
        self.inflater.builder.ui.tick_in()
    }

    pub fn note_tick(&mut self) {
        self.inflater.builder.ui.note_tick();
    }

    pub fn note_resize(&mut self, w: i32, h: i32, now: Instant) {
        self.session.note_resize(w, h, now);
    }

    pub fn note_dpr(&mut self, dpr: f32, now: Instant) {
        self.inflater.builder.ui.note_dpr(dpr);
        self.session.note_dpr(dpr, now);
    }

    pub fn note_focus(&mut self, focused: bool) -> io::Result<()> {
        self.inflater.builder.ui.set_window_active(focused);
        self.session.note_focus(focused)
    }

    pub fn note_visible(&mut self, visible: bool) -> io::Result<()> {
        self.session.note_visible(visible)
    }

    pub fn note_fullscreen(&mut self, on: bool) -> io::Result<()> {
        self.session.note_fullscreen(on)
    }

    pub fn note_system(&mut self, system: System) -> io::Result<()> {
        self.inflater
            .builder
            .ui
            .set_system_reduced_motion(system.reduced_motion);
        self.session.note_system(system)
    }

    pub fn note_file_drag(&mut self, over: bool) -> io::Result<()> {
        self.session.note_file_drag(over)
    }

    pub fn note_file_drop(&mut self, files: &[DropFile], x: f64, y: f64) -> io::Result<()> {
        self.session.note_file_drop(files, x, y)
    }

    pub fn pointer_down(&mut self, x: f32, y: f32, now: Instant) {
        self.inflater.builder.ui.pointer_down(x, y);
        self.flush_events(now);
    }

    pub fn pointer_move(&mut self, x: f32, y: f32, now: Instant) {
        self.inflater.builder.ui.pointer_move(x, y);
        self.flush_events(now);
    }

    pub fn pointer_up(&mut self, x: f32, y: f32, now: Instant) {
        self.inflater.builder.ui.pointer_up(x, y);
        self.flush_events(now);
    }

    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32, now: Instant) {
        self.inflater.builder.ui.wheel(x, y, dx, dy);
        self.flush_events(now);
    }

    pub fn key_down(&mut self, k: &Key, now: Instant) -> bool {
        let handled = self.inflater.builder.ui.key_down(k);
        self.flush_events(now);
        handled
    }

    pub fn char_input(&mut self, r: char, now: Instant) {
        self.inflater.builder.ui.char_input(r);
        self.flush_events(now);
    }

    pub fn context_click(&mut self, x: f32, y: f32, now: Instant) {
        self.inflater.builder.ui.context_click(x, y);
        self.flush_events(now);
    }

    pub fn right_down(&mut self, x: f32, y: f32, now: Instant) -> bool {
        let handled = self.inflater.builder.ui.right_down(x, y);
        self.flush_events(now);
        handled
    }

    pub fn right_up(&mut self, x: f32, y: f32, now: Instant) {
        self.inflater.builder.ui.right_up(x, y);
        self.flush_events(now);
    }

    pub fn aux_down(&mut self, button: i32, now: Instant) {
        self.inflater.builder.ui.aux_down(button);
        self.flush_events(now);
    }

    pub fn button(&mut self, button: i32, down: bool, x: f32, y: f32, k: &Key, now: Instant) -> bool {
        let handled = self.inflater.builder.ui.button(button, down, x, y, k);
        self.flush_events(now);
        handled
    }

    pub fn window_drag_at(&mut self, x: f32, y: f32) -> bool {
        self.inflater.builder.ui.window_drag_at(x, y)
    }

    pub fn focused_text(&self) -> Option<TextState> {
        self.inflater.builder.ui.focused_text()
    }

    pub fn sync_text(
        &mut self,
        value: &str,
        sel_start: usize,
        sel_end: usize,
        typed: bool,
        now: Instant,
    ) {
        self.inflater
            .builder
            .ui
            .sync_text(value, sel_start, sel_end, typed);
        self.flush_events(now);
    }

    pub fn semantics(&mut self) -> Vec<SemanticNode> {
        self.inflater.builder.ui.semantics()
    }

    pub fn activate(&mut self, id: WidgetId, row: i32, now: Instant) {
        self.inflater.builder.ui.activate(id, row);
        self.flush_events(now);
    }
}

fn parse_motion(s: &str) -> Motion {
    match s {
        "full" => Motion::Full,
        "reduced" => Motion::Reduced,
        _ => Motion::System,
    }
}
