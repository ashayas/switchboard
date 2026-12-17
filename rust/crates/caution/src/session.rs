//! Port of session.go: the per-connection session, its event loop and dispatch.

use crate::conn::Conn;
use crate::filedrop::{DropAssembly, PasteAssembly};
use crate::gojson::{self, Sorted};
use crate::node::{self, row_window, Node, NodeSnap, PV};
use crate::ops::Op;
use crate::termgrid::{dispatch_term, to_i32, to_int};
use crate::types::*;
use caution_wire::{self as wire, Event, Msg};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::marker::PhantomData;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Builds a session's root node; called on the session thread for each new session.
pub type MountFunc = Arc<dyn Fn(&Session) -> Node + Send + Sync>;

pub(crate) type RemoteJob = Box<dyn FnOnce(&Session) + Send>;

pub(crate) enum Job {
    Remote(RemoteJob),
    Local(u64),
}

pub(crate) struct ClientMsg {
    pub t: String,
    pub id: i64,
    pub ev: Event,
    pub value: Value,
    pub seq: i64,
    pub err: String,
    pub from: u64,
}

impl ClientMsg {
    pub(crate) fn parse(b: &[u8], from: u64) -> Option<ClientMsg> {
        let v: Value = serde_json::from_slice(b).ok()?;
        let o = v.as_object()?;
        let str_of = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        Some(ClientMsg {
            t: str_of("t"),
            id: to_int(o.get("id")),
            ev: serde_json::from_value(o.get("ev").cloned().unwrap_or(Value::String(String::new())))
                .unwrap_or(Event::Unknown(String::new())),
            value: o.get("value").cloned().unwrap_or(Value::Null),
            seq: to_int(o.get("seq")),
            err: str_of("err"),
            from,
        })
    }
}

pub(crate) struct Adopted {
    pub conn: Arc<dyn Conn>,
    pub id: u64,
    pub vw: f64,
    pub vh: f64,
    pub dpr: f64,
    pub seq: i64,
    pub system: Option<Value>,
}

pub(crate) enum Ev {
    Msg(ClientMsg),
    Wake,
    Adopt(Adopted),
    Dead(u64),
    Close,
}

/// State shared with other threads (`SessionHandle`, readers, the registry).
pub(crate) struct Shared {
    pub tx: Sender<Ev>,
    pub jobs: Mutex<VecDeque<Job>>,
    pub done: AtomicBool,
    pub done_lock: Mutex<Vec<Sender<()>>>,
    pub done_cv: Condvar,
    pub view: Mutex<(f64, f64)>,
    pub unfocused: AtomicBool,
    pub hidden: AtomicBool,
    pub closing: AtomicBool,
}

impl Shared {
    pub(crate) fn new(tx: Sender<Ev>) -> Arc<Shared> {
        Arc::new(Shared {
            tx,
            jobs: Mutex::new(VecDeque::new()),
            done: AtomicBool::new(false),
            done_lock: Mutex::new(Vec::new()),
            done_cv: Condvar::new(),
            view: Mutex::new((0.0, 0.0)),
            unfocused: AtomicBool::new(false),
            hidden: AtomicBool::new(false),
            closing: AtomicBool::new(false),
        })
    }
    fn finish(&self) {
        let mut g = self.done_lock.lock().unwrap();
        self.done.store(true, Ordering::SeqCst);
        g.clear(); // dropping the senders disconnects every Done::receiver
        self.done_cv.notify_all();
    }
}

/// A `Send + Sync` handle for reaching a session from other threads.
#[derive(Clone)]
pub struct SessionHandle(pub(crate) Arc<Shared>);

impl SessionHandle {
    /// Runs `f` on the session thread, then flushes (Go `Session.Update` from a goroutine).
    /// Dropped silently once the session has ended.
    pub fn update(&self, f: impl FnOnce(&Session) + Send + 'static) {
        if self.0.done.load(Ordering::SeqCst) {
            return;
        }
        self.0.jobs.lock().unwrap().push_back(Job::Remote(Box::new(f)));
        let _ = self.0.tx.send(Ev::Wake);
    }
    pub fn close(&self) {
        self.0.closing.store(true, Ordering::SeqCst);
        let _ = self.0.tx.send(Ev::Close);
    }
    pub fn done(&self) -> Done {
        Done(self.0.clone())
    }
    pub fn is_done(&self) -> bool {
        self.0.done.load(Ordering::SeqCst)
    }
    pub fn viewport(&self) -> (f64, f64) {
        *self.0.view.lock().unwrap()
    }
    pub fn focused(&self) -> bool {
        !self.0.unfocused.load(Ordering::SeqCst)
    }
    pub fn visible(&self) -> bool {
        !self.0.hidden.load(Ordering::SeqCst)
    }
}

/// Go's `Session.Done()` channel.
#[derive(Clone)]
pub struct Done(Arc<Shared>);
impl Done {
    pub fn is_done(&self) -> bool {
        self.0.done.load(Ordering::SeqCst)
    }
    pub fn wait(&self) {
        let mut g = self.0.done_lock.lock().unwrap();
        while !self.0.done.load(Ordering::SeqCst) {
            g = self.0.done_cv.wait(g).unwrap();
        }
    }
    /// True when the session ended within `d`.
    pub fn wait_timeout(&self, d: Duration) -> bool {
        let deadline = Instant::now() + d;
        let mut g = self.0.done_lock.lock().unwrap();
        while !self.0.done.load(Ordering::SeqCst) {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            g = self.0.done_cv.wait_timeout(g, deadline - now).unwrap().0;
        }
        true
    }
    /// A receiver that disconnects when the session ends (`recv_timeout` → `Disconnected`).
    pub fn receiver(&self) -> Receiver<()> {
        let (tx, rx) = mpsc::channel();
        let mut g = self.0.done_lock.lock().unwrap();
        if !self.0.done.load(Ordering::SeqCst) {
            g.push(tx);
        }
        rx
    }
}

struct PinTicket {
    handle: SessionHandle,
    id: u64,
}
impl Drop for PinTicket {
    fn drop(&mut self) {
        let id = self.id;
        self.handle.update(move |s| {
            s.0.pins.borrow_mut().remove(&id);
        });
    }
}

/// A sendable ticket for a `!Send` value pinned to the session thread (see API.md §0.3).
pub struct Pinned<T: 'static> {
    ticket: Arc<PinTicket>,
    _t: PhantomData<fn() -> T>,
}
impl<T: 'static> Clone for Pinned<T> {
    fn clone(&self) -> Self {
        Pinned { ticket: self.ticket.clone(), _t: PhantomData }
    }
}
impl<T: 'static> Pinned<T> {
    /// Runs `f` with the value on the session thread.
    pub fn update(&self, f: impl FnOnce(&T) + Send + 'static) {
        let id = self.ticket.id;
        let keep = self.ticket.clone();
        self.ticket.handle.update(move |s| {
            let v = s.0.pins.borrow().get(&id).cloned();
            if let Some(v) = v {
                if let Some(v) = v.downcast_ref::<T>() {
                    f(v);
                }
            }
            drop(keep);
        });
    }
    pub fn handle(&self) -> SessionHandle {
        self.ticket.handle.clone()
    }
}

#[derive(Default)]
struct Bucket {
    tokens: f64,
    last: Option<Instant>,
}
impl Bucket {
    fn take(&mut self) -> bool {
        let now = Instant::now();
        self.tokens = match self.last {
            None => 240.0,
            Some(l) => (self.tokens + now.duration_since(l).as_secs_f64() * 120.0).min(240.0),
        };
        self.last = Some(now);
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

pub(crate) struct FontFamily {
    pub family: String,
    pub srcs: Vec<String>,
}

pub(crate) struct PendingRequest {
    pub conn: Option<u64>,
    pub done: Box<dyn FnOnce(Result<Value, Error>)>,
}

/// Session state that lives on the session thread.
pub(crate) struct State {
    pub sid: i64,
    pub token: String,
    pub conn: Option<(u64, Arc<dyn Conn>)>,
    pub root: Option<Node>,
    pub next_id: i32,
    pub seq: i64,
    pub grace: Duration,
    pub mounted: bool,
    pub theme: Option<BTreeMap<String, String>>,
    pub metrics: Option<BTreeMap<String, f64>>,
    pub title: String,
    pub motion: Option<wire::Motion>,
    pub menu: Option<Vec<Value>>,
    pub menu_handlers: HashMap<i64, Callback>,
    pub status: Option<Value>,
    pub status_handlers: HashMap<i64, Callback>,
    pub on_close: Option<Rc<dyn Fn() -> bool>>,
    pub keys: Option<Vec<Value>>,
    pub key_handlers: HashMap<i64, Callback>,
    pub key_id: i64,
    pub on_aux: Option<Rc<dyn Fn(i32)>>,
    pub on_fullscreen: Option<Rc<dyn Fn(bool)>>,
    pub fullscreen: bool,
    pub on_focus: Option<Rc<dyn Fn(bool)>>,
    pub on_visible: Option<Rc<dyn Fn(bool)>>,
    pub idle_after: Duration,
    pub on_idle: Option<Rc<dyn Fn(bool)>>,
    pub on_file_drop: Option<Rc<dyn Fn(Vec<File>, f64, f64)>>,
    pub on_file_drag: Option<Rc<dyn Fn(bool)>>,
    pub drop: DropAssembly,
    pub paste: PasteAssembly,
    pub max_drop_bytes: i64,
    pub preloads: Option<Vec<String>>,
    pub sound_preloads: Option<Vec<String>>,
    pub fonts: Option<Vec<FontFamily>>,
    pub font_ui: String,
    pub font_mono: String,
    pub font_fallback: Option<Vec<String>>,
    pub sounds: Option<BTreeMap<String, String>>,
    pub loops: Vec<String>,
    pub cookies: Vec<String>,
    pub req_id: i64,
    pub pending: BTreeMap<i64, PendingRequest>,
    pub ended: bool,
    pub failing_late: bool,
    pub badge: String,
    pub reduced_motion: bool,
    pub scheme: Option<ColorScheme>,
    pub on_scheme: Option<Rc<dyn Fn(ColorScheme)>>,
    pub focus: Option<Node>,
    pub focus_pending: bool,
    pub vw: f64,
    pub vh: f64,
    pub dpr: f64,
    pub on_resize: Option<Rc<dyn Fn(f64, f64)>>,
    events: Bucket,
    pointer: Bucket,
    pub identity: Value,
    pub request: Option<Arc<crate::http::Request>>,
}

pub(crate) struct SessInner {
    pub st: RefCell<State>,
    pub ops: RefCell<Vec<Op>>,
    pub nodes: RefCell<HashMap<i32, Node>>,
    pub shared: Arc<Shared>,
    pub pins: RefCell<HashMap<u64, Rc<dyn Any>>>,
    pub local_jobs: RefCell<HashMap<u64, Box<dyn FnOnce()>>>,
    next_local: Cell<u64>,
    pub rx: RefCell<Option<Receiver<Ev>>>,
}

/// The per-connection session (Go `*Session`). A cheap clonable handle; `!Send`.
#[derive(Clone)]
pub struct Session(pub(crate) Rc<SessInner>);

pub(crate) struct Init {
    pub sid: i64,
    pub token: String,
    pub grace: Duration,
    pub max_drop_bytes: i64,
    pub vw: f64,
    pub vh: f64,
    pub dpr: f64,
    pub identity: Value,
    pub request: Option<Arc<crate::http::Request>>,
    pub system: Option<Value>,
}

impl Default for Init {
    fn default() -> Self {
        Init {
            sid: 0,
            token: String::new(),
            grace: Duration::from_secs(60),
            max_drop_bytes: crate::filedrop::DEFAULT_MAX_DROP_BYTES,
            vw: 0.0,
            vh: 0.0,
            dpr: 0.0,
            identity: Value::Null,
            request: None,
            system: None,
        }
    }
}

static NEXT_PIN: AtomicU64 = AtomicU64::new(1);

impl Session {
    pub(crate) fn new(shared: Arc<Shared>, init: Init) -> Session {
        *shared.view.lock().unwrap() = (init.vw, init.vh);
        let s = Session(Rc::new(SessInner {
            st: RefCell::new(State {
                sid: init.sid,
                token: init.token,
                conn: None,
                root: None,
                next_id: 0,
                seq: 0,
                grace: init.grace,
                mounted: false,
                theme: None,
                metrics: None,
                title: String::new(),
                motion: None,
                menu: None,
                menu_handlers: HashMap::new(),
                status: None,
                status_handlers: HashMap::new(),
                on_close: None,
                keys: None,
                key_handlers: HashMap::new(),
                key_id: 0,
                on_aux: None,
                on_fullscreen: None,
                fullscreen: false,
                on_focus: None,
                on_visible: None,
                idle_after: Duration::ZERO,
                on_idle: None,
                on_file_drop: None,
                on_file_drag: None,
                drop: DropAssembly::default(),
                paste: PasteAssembly::default(),
                max_drop_bytes: init.max_drop_bytes,
                preloads: None,
                sound_preloads: None,
                fonts: None,
                font_ui: String::new(),
                font_mono: String::new(),
                font_fallback: None,
                sounds: None,
                loops: Vec::new(),
                cookies: Vec::new(),
                req_id: 0,
                pending: BTreeMap::new(),
                ended: false,
                failing_late: false,
                badge: String::new(),
                reduced_motion: false,
                scheme: None,
                on_scheme: None,
                focus: None,
                focus_pending: false,
                vw: init.vw,
                vh: init.vh,
                dpr: init.dpr,
                on_resize: None,
                events: Bucket::default(),
                pointer: Bucket::default(),
                identity: init.identity,
                request: init.request,
            }),
            ops: RefCell::new(Vec::new()),
            nodes: RefCell::new(HashMap::new()),
            shared,
            pins: RefCell::new(HashMap::new()),
            local_jobs: RefCell::new(HashMap::new()),
            next_local: Cell::new(1),
            rx: RefCell::new(None),
        }));
        if let Some(sys) = init.system {
            s.note_system(&sys);
        }
        s
    }

    /// A session with no connection and `root` mounted, for tests (Go's `liveSession`).
    /// Ops queue up; read them with [`Session::ops_json`] / [`Session::take_ops_json`],
    /// run posted updates with [`Session::run_pending`] and fake client events with
    /// [`Session::inject`].
    pub fn headless(root: Node) -> Session {
        let (tx, rx) = mpsc::channel();
        let s = Session::new(Shared::new(tx), Init::default());
        *s.0.rx.borrow_mut() = Some(rx);
        s.0.st.borrow_mut().root = Some(root.clone());
        s.0.attach(&root);
        s.0.st.borrow_mut().mounted = true;
        s
    }

    /// The queued ops as Go would encode them (`json.Marshal(s.ops)`).
    pub fn ops_json(&self) -> String {
        gojson::marshal_string(&*self.0.ops.borrow())
    }
    /// Like [`Session::ops_json`], then clears the queue.
    pub fn take_ops_json(&self) -> String {
        let out = self.ops_json();
        self.0.ops.borrow_mut().clear();
        out
    }
    /// Runs queued updates (headless sessions have no loop of their own).
    pub fn run_pending(&self) {
        self.run_jobs();
    }
    /// Dispatches a client message (JSON, as the terminal would send it) without flushing.
    pub fn inject(&self, msg: &str) {
        if let Some(m) = ClientMsg::parse(msg.as_bytes(), self.conn_id().unwrap_or(0)) {
            self.safely("event handler", || self.dispatch(m));
        }
    }
    /// The number of attached nodes (tests).
    pub fn node_count(&self) -> usize {
        self.0.nodes.borrow().len()
    }
    /// The attached node with wire id `id` (tests).
    pub fn node_by_id(&self, id: i32) -> Option<Node> {
        self.0.nodes.borrow().get(&id).cloned()
    }
    pub fn root(&self) -> Option<Node> {
        self.0.st.borrow().root.clone()
    }
    /// Whether a client transport is currently attached (tests).
    pub fn is_connected(&self) -> bool {
        self.0.st.borrow().conn.is_some()
    }

    fn conn_id(&self) -> Option<u64> {
        self.0.st.borrow().conn.as_ref().map(|c| c.0)
    }

    // ---- threading ------------------------------------------------------------------------

    pub fn handle(&self) -> SessionHandle {
        SessionHandle(self.0.shared.clone())
    }
    /// Defers `f` until after the current dispatch, FIFO with remote updates.
    pub fn update(&self, f: impl FnOnce() + 'static) {
        if self.0.shared.done.load(Ordering::SeqCst) {
            return;
        }
        let id = self.0.next_local.get();
        self.0.next_local.set(id + 1);
        self.0.local_jobs.borrow_mut().insert(id, Box::new(f));
        self.0.shared.jobs.lock().unwrap().push_back(Job::Local(id));
        let _ = self.0.shared.tx.send(Ev::Wake);
    }
    /// Pins `v` to this session's thread; see [`Pinned`].
    pub fn pin<T: 'static>(&self, v: T) -> Pinned<T> {
        let id = NEXT_PIN.fetch_add(1, Ordering::Relaxed);
        self.0.pins.borrow_mut().insert(id, Rc::new(v));
        Pinned { ticket: Arc::new(PinTicket { handle: self.handle(), id }), _t: PhantomData }
    }
    pub fn done(&self) -> Done {
        Done(self.0.shared.clone())
    }
    pub fn close(&self) {
        self.handle().close();
    }
    pub fn viewport(&self) -> (f64, f64) {
        let st = self.0.st.borrow();
        (st.vw, st.vh)
    }
    pub fn on_resize(&self, f: impl Fn(f64, f64) + 'static) {
        self.0.st.borrow_mut().on_resize = Some(Rc::new(f));
    }
    pub fn identity(&self) -> Value {
        self.0.st.borrow().identity.clone()
    }
    pub fn request(&self) -> Option<Arc<crate::http::Request>> {
        self.0.st.borrow().request.clone()
    }

    fn run_jobs(&self) {
        let jobs: Vec<Job> = self.0.shared.jobs.lock().unwrap().drain(..).collect();
        for j in jobs {
            match j {
                Job::Remote(f) => self.safely("update", || f(self)),
                Job::Local(id) => {
                    let f = self.0.local_jobs.borrow_mut().remove(&id);
                    if let Some(f) = f {
                        self.safely("update", f);
                    }
                }
            }
        }
    }

    pub(crate) fn push_op(&self, op: Op) {
        self.0.ops.borrow_mut().push(op);
    }
    pub(crate) fn mounted(&self) -> bool {
        self.0.st.borrow().mounted
    }
    pub(crate) fn push_if_mounted(&self, op: Value) {
        if self.mounted() {
            self.push_op(Op::Raw(op));
        }
    }

    // ---- theme, resources, sound ----------------------------------------------------------

    pub fn set_theme<K: Into<String>, V: Into<String>>(&self, tokens: impl IntoIterator<Item = (K, V)>) {
        let t: BTreeMap<String, String> = tokens.into_iter().map(|(k, v)| (k.into(), v.into())).collect();
        self.0.st.borrow_mut().theme = Some(t.clone());
        self.push_if_mounted(json!({"op": "theme", "tokens": t}));
    }
    pub fn set_metrics<K: Into<String>>(&self, tokens: impl IntoIterator<Item = (K, f64)>) {
        let t: BTreeMap<String, f64> = tokens.into_iter().map(|(k, v)| (k.into(), v)).collect();
        self.0.st.borrow_mut().metrics = Some(t.clone());
        self.push_if_mounted(json!({"op": "metrics", "metrics": t}));
    }
    pub fn save_file(&self, name: impl Into<String>, data: &[u8]) {
        use base64::Engine;
        let d = base64::engine::general_purpose::STANDARD.encode(data);
        self.push_if_mounted(json!({"op": "save", "name": name.into(), "data": d}));
    }
    pub fn write_clipboard(&self, text: impl Into<String>) {
        self.push_if_mounted(json!({"op": "clipboard", "text": text.into()}));
    }
    pub fn set_title(&self, title: impl Into<String>) {
        let t = title.into();
        self.0.st.borrow_mut().title = t.clone();
        self.push_if_mounted(json!({"op": "title", "title": t}));
    }
    pub fn set_motion(&self, m: Motion) {
        let v = m.as_str().to_string();
        self.0.st.borrow_mut().motion = Some(m);
        self.push_if_mounted(json!({"op": "motion", "motion": v}));
    }
    pub fn set_cookie(&self, c: &crate::http::Cookie) {
        let mut cc = c.clone();
        cc.http_only = false;
        if cc.path.is_empty() {
            cc.path = "/".into();
        }
        let raw = cc.to_header_string();
        if raw.is_empty() {
            log::warn!("caution: session {} dropped invalid cookie {:?}", self.0.st.borrow().sid, c.name);
            return;
        }
        self.0.st.borrow_mut().cookies.push(raw);
    }
    pub fn preload<S: Into<String>>(&self, srcs: impl IntoIterator<Item = S>) {
        let fresh = {
            let mut st = self.0.st.borrow_mut();
            let list = st.preloads.get_or_insert_with(Vec::new);
            add_fresh(list, srcs)
        };
        if !fresh.is_empty() {
            self.push_if_mounted(json!({"op": "resource", "images": fresh}));
        }
    }
    pub fn add_font<S: Into<String>>(&self, family: impl Into<String>, srcs: impl IntoIterator<Item = S>) {
        let family = family.into();
        let srcs: Vec<String> = srcs.into_iter().map(Into::into).collect();
        crate::measure::note_measure_font(&family, &srcs);
        let fresh = {
            let mut st = self.0.st.borrow_mut();
            let fonts = st.fonts.get_or_insert_with(Vec::new);
            let i = match fonts.iter().position(|f| f.family == family) {
                Some(i) => i,
                None => {
                    fonts.push(FontFamily { family: family.clone(), srcs: Vec::new() });
                    fonts.len() - 1
                }
            };
            add_fresh(&mut fonts[i].srcs, srcs)
        };
        if !fresh.is_empty() {
            self.push_if_mounted(json!({"op": "resource", "fonts": [{"family": family, "srcs": fresh}]}));
        }
    }
    pub fn add_font_data(&self, family: impl Into<String>, data: impl IntoIterator<Item = Vec<u8>>) {
        let srcs: Vec<String> = data.into_iter().map(|d| format!("/fonts/{}", crate::assets::font_key(d))).collect();
        self.add_font(family, srcs);
    }
    pub fn set_fonts<S: Into<String>>(&self, ui: impl Into<String>, mono: impl Into<String>, fallback: impl IntoIterator<Item = S>) {
        let (ui, mono) = (ui.into(), mono.into());
        let fb: Vec<String> = fallback.into_iter().map(Into::into).collect();
        let fb = if fb.is_empty() { None } else { Some(fb) };
        {
            let mut st = self.0.st.borrow_mut();
            st.font_ui = ui.clone();
            st.font_mono = mono.clone();
            st.font_fallback = fb.clone();
        }
        let mut op = json!({"op": "fonts", "ui": ui, "mono": mono});
        if let Some(fb) = fb {
            op["fallback"] = json!(fb);
        }
        self.push_if_mounted(op);
    }
    pub fn set_sounds<K: Into<String>, V: Into<String>>(&self, tokens: impl IntoIterator<Item = (K, V)>) {
        let t: BTreeMap<String, String> = tokens.into_iter().map(|(k, v)| (k.into(), v.into())).collect();
        self.0.st.borrow_mut().sounds = Some(t.clone());
        self.push_if_mounted(json!({"op": "sounds", "tokens": t}));
    }
    pub fn preload_sounds<S: Into<String>>(&self, srcs: impl IntoIterator<Item = S>) {
        let fresh = {
            let mut st = self.0.st.borrow_mut();
            let list = st.sound_preloads.get_or_insert_with(Vec::new);
            add_fresh(list, srcs)
        };
        if !fresh.is_empty() {
            self.push_if_mounted(json!({"op": "resource", "sounds": fresh}));
        }
    }
    pub fn play(&self, src: impl Into<String>) {
        self.push_if_mounted(json!({"op": "play", "src": src.into()}));
    }
    pub fn loop_(&self, src: impl Into<String>) {
        let src = src.into();
        {
            let mut st = self.0.st.borrow_mut();
            if st.loops.contains(&src) {
                return;
            }
            st.loops.push(src.clone());
        }
        self.push_if_mounted(json!({"op": "play", "src": src, "loop": true}));
    }
    pub fn stop(&self, src: impl Into<String>) {
        let src = src.into();
        self.0.st.borrow_mut().loops.retain(|l| *l != src);
        self.push_if_mounted(json!({"op": "stop", "src": src}));
    }
    pub fn stop_all(&self) {
        self.0.st.borrow_mut().loops.clear();
        self.push_if_mounted(json!({"op": "stop"}));
    }

    // ---- keys, window events --------------------------------------------------------------

    /// Binds a key combo; panics on an invalid combo, as in Go.
    pub fn on_key(&self, combo: &str, f: impl Fn() + 'static) -> KeyRemover {
        let key = match wire::combo(combo) {
            Ok(k) => k,
            Err(e) => panic!("caution: {e}"),
        };
        let id = {
            let mut st = self.0.st.borrow_mut();
            st.key_id += 1;
            let id = st.key_id;
            st.keys.get_or_insert_with(Vec::new).push(json!({"id": id, "key": key}));
            st.key_handlers.insert(id, Rc::new(f));
            id
        };
        self.send_keys();
        KeyRemover { sess: Rc::downgrade(&self.0), id }
    }
    fn send_keys(&self) {
        let keys = self.0.st.borrow().keys.clone().unwrap_or_default();
        self.push_if_mounted(json!({"op": "keys", "keys": keys}));
    }
    pub fn on_aux(&self, f: impl Fn(i32) + 'static) {
        self.0.st.borrow_mut().on_aux = Some(Rc::new(f));
    }
    pub fn on_fullscreen(&self, f: impl Fn(bool) + 'static) {
        self.0.st.borrow_mut().on_fullscreen = Some(Rc::new(f));
    }
    pub fn fullscreen(&self) -> bool {
        self.0.st.borrow().fullscreen
    }
    pub fn on_focus(&self, f: impl Fn(bool) + 'static) {
        self.0.st.borrow_mut().on_focus = Some(Rc::new(f));
    }
    pub fn focused(&self) -> bool {
        !self.0.shared.unfocused.load(Ordering::SeqCst)
    }
    pub fn on_visible(&self, f: impl Fn(bool) + 'static) {
        self.0.st.borrow_mut().on_visible = Some(Rc::new(f));
    }
    pub fn visible(&self) -> bool {
        !self.0.shared.hidden.load(Ordering::SeqCst)
    }
    pub fn on_idle(&self, after: Duration, f: impl Fn(bool) + 'static) {
        {
            let mut st = self.0.st.borrow_mut();
            st.idle_after = after;
            st.on_idle = Some(Rc::new(f));
        }
        self.push_if_mounted(json!({"op": "idle", "after": after.as_millis() as i64}));
    }
    /// Go `OnIdle(_, nil)`.
    pub fn clear_idle(&self) {
        {
            let mut st = self.0.st.borrow_mut();
            st.idle_after = Duration::ZERO;
            st.on_idle = None;
        }
        self.push_if_mounted(json!({"op": "idle", "after": 0}));
    }
    pub fn on_file_drop(&self, f: impl Fn(Vec<File>, f64, f64) + 'static) {
        self.0.st.borrow_mut().on_file_drop = Some(Rc::new(f));
    }
    pub fn on_file_drag(&self, f: impl Fn(bool) + 'static) {
        self.0.st.borrow_mut().on_file_drag = Some(Rc::new(f));
    }

    // ---- root and crash UI ----------------------------------------------------------------

    pub fn set_root(&self, root: Node) {
        let old = self.0.st.borrow_mut().root.take();
        if let Some(old) = old {
            self.0.detach(&old);
        }
        self.0.nodes.borrow_mut().clear();
        {
            let mut st = self.0.st.borrow_mut();
            st.next_id = 0;
            st.root = Some(root.clone());
        }
        unnumber(&root);
        self.0.attach(&root);
        self.send_mount();
    }

    pub(crate) fn safely(&self, what: &str, f: impl FnOnce()) {
        if let Err(p) = catch_unwind(AssertUnwindSafe(f)) {
            let msg = panic_message(&p);
            log::warn!("caution: session {} panic in {}: {}", self.0.st.try_borrow().map(|s| s.sid).unwrap_or(0), what, msg);
            self.show_crash(&msg);
        }
    }

    fn show_crash(&self, msg: &str) {
        let root = {
            let st = match self.0.st.try_borrow() {
                Ok(st) => st,
                Err(_) => return,
            };
            if !st.mounted {
                return;
            }
            match &st.root {
                Some(r) => r.clone(),
                None => return,
            }
        };
        let dlg = node::dialog("Internal error").card_size(540.0, 190.0);
        let w1 = dlg.downgrade();
        let w2 = dlg.downgrade();
        dlg.on_dismiss(move || {
            if let Some(d) = w1.upgrade() {
                d.remove()
            }
        });
        dlg.kids([
            node::label("a server-side handler panicked; the app may be in an inconsistent state")
                .font_size(13.0)
                .color("$inkDim")
                .anchor(A::new().left(20.0).top(14.0).right(20.0)),
            node::label(msg)
                .font_size(12.0)
                .mono()
                .color("#ff6b6b")
                .selectable()
                .anchor(A::new().left(20.0).top(44.0).right(20.0)),
            node::button("Dismiss").anchor(A::new().right(20.0).bottom(16.0)).on_click(move || {
                if let Some(d) = w2.upgrade() {
                    d.remove()
                }
            }),
        ]);
        root.add(dlg);
    }

    // ---- wire out ---------------------------------------------------------------------------

    fn write(&self, conn: &Arc<dyn Conn>, b: &[u8]) -> bool {
        match conn.write_message(b) {
            Ok(()) => true,
            Err(e) => {
                log::info!("caution: session {} write failed: {}", self.0.st.borrow().sid, e);
                false
            }
        }
    }

    pub(crate) fn send_mount(&self) {
        {
            self.0.ops.borrow_mut().retain(Op::is_request);
        }
        let conn = {
            let mut st = self.0.st.borrow_mut();
            st.seq += 1;
            match &st.conn {
                Some((_, c)) => c.clone(),
                None => return,
            }
        };
        let b = {
            let st = self.0.st.borrow();
            let root = match &st.root {
                Some(r) => NodeSnap::of(r),
                None => return,
            };
            let focus = st.focus.as_ref().filter(|f| self.owns(f)).map(|f| f.id());
            let fonts = (!st.font_ui.is_empty() || !st.font_mono.is_empty() || st.font_fallback.is_some()).then(|| {
                let mut m = json!({"ui": st.font_ui, "mono": st.font_mono});
                if let Some(fb) = &st.font_fallback {
                    m["fallback"] = json!(fb);
                }
                m
            });
            let resources = (st.preloads.is_some() || st.sound_preloads.is_some() || st.fonts.is_some()).then(|| {
                let mut m = Map::new();
                if let Some(p) = &st.preloads {
                    m.insert("images".into(), json!(p));
                }
                if let Some(p) = &st.sound_preloads {
                    m.insert("sounds".into(), json!(p));
                }
                if let Some(f) = &st.fonts {
                    m.insert(
                        "fonts".into(),
                        Value::Array(f.iter().map(|f| json!({"family": f.family, "srcs": f.srcs})).collect()),
                    );
                }
                Value::Object(m)
            });
            let msg = MountMsg {
                badge: (!st.badge.is_empty()).then(|| st.badge.clone()),
                bundle: crate::assets::bundle_hash(),
                close_intercept: st.on_close.is_some().then_some(true),
                cookies: (!st.cookies.is_empty()).then(|| st.cookies.clone()),
                file_cap: st.max_drop_bytes,
                focus,
                fonts: fonts.map(SV),
                idle: (st.idle_after > Duration::ZERO).then(|| st.idle_after.as_millis() as i64),
                keys: st.keys.clone().map(|k| SV(Value::Array(k))),
                loops: (!st.loops.is_empty()).then(|| st.loops.clone()),
                menu: st.menu.clone().map(|m| SV(Value::Array(m))),
                metrics: st.metrics.clone(),
                motion: st.motion.as_ref().map(|m| m.as_str().to_string()).filter(|m| !m.is_empty()),
                resources: resources.map(SV),
                root,
                seq: st.seq,
                sid: st.token.clone(),
                sounds: st.sounds.clone(),
                status: st.status.clone().map(SV),
                t: Msg::Mount.as_str().to_string(),
                theme: st.theme.clone(),
                title: (!st.title.is_empty()).then(|| st.title.clone()),
            };
            gojson::encode_line(&msg)
        };
        if self.write(&conn, &b) {
            self.0.st.borrow_mut().cookies.clear();
        }
    }

    fn owns(&self, n: &Node) -> bool {
        n.sess().is_some_and(|s| Rc::ptr_eq(&s, &self.0))
    }

    #[cfg(test)]
    pub(crate) fn queue_pending_focus_for_test(&self) {
        self.queue_pending_focus();
    }

    fn queue_pending_focus(&self) {
        let f = {
            let mut st = self.0.st.borrow_mut();
            if !st.focus_pending {
                return;
            }
            st.focus_pending = false;
            st.focus.clone()
        };
        if let Some(f) = f.filter(|f| self.owns(f)) {
            self.0.queue_cmd(f.id(), wire::Cmd::Focus, None);
        }
    }

    pub(crate) fn flush(&self) {
        self.queue_pending_focus();
        let conn = {
            let mut st = self.0.st.borrow_mut();
            let no_ops = self.0.ops.borrow().is_empty();
            if no_ops && (st.cookies.is_empty() || st.conn.is_none()) {
                return;
            }
            st.seq += 1;
            match &st.conn {
                None => {
                    self.0.ops.borrow_mut().clear();
                    return;
                }
                Some((_, c)) => c.clone(),
            }
        };
        let (seq, cookies) = {
            let st = self.0.st.borrow();
            (st.seq, st.cookies.clone())
        };
        let mut ops = std::mem::take(&mut *self.0.ops.borrow_mut());
        for c in cookies {
            ops.push(Op::Raw(json!({"op": "cookie", "cookie": c})));
        }
        let b = gojson::encode_line(&PatchMsg { ops: &ops, seq, t: Msg::Patch.as_str() });
        drop(ops);
        if self.write(&conn, &b) {
            self.0.st.borrow_mut().cookies.clear();
        }
    }

    // ---- wire in ----------------------------------------------------------------------------

    fn bucket_ok(&self, m: &ClientMsg) -> bool {
        let pointer = m.ev == Event::TermMouse
            && matches!(m.value.get("kind").and_then(Value::as_str), Some("motion" | "drag" | "wheel"));
        let mut st = self.0.st.borrow_mut();
        if pointer {
            st.pointer.take()
        } else {
            st.events.take()
        }
    }

    pub(crate) fn dispatch(&self, m: ClientMsg) {
        if m.t == Msg::Reply.as_str() {
            self.reply(m);
            return;
        }
        if m.t != Msg::Event.as_str() {
            return;
        }
        if m.ev != Event::FileDrop && m.ev != Event::LargePaste && !self.bucket_ok(&m) {
            log::debug!("caution: session {} event flood - dropping {}", self.0.st.borrow().sid, m.ev.as_str());
            return;
        }
        let v = &m.value;
        let num = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let st = || self.0.st.borrow();
        if m.id == 0 {
            match m.ev {
                Event::Resize => {
                    let (w, h) = (num("w"), num("h"));
                    if w > 0.0 && h > 0.0 {
                        let cb = {
                            let mut st = self.0.st.borrow_mut();
                            st.vw = w;
                            st.vh = h;
                            let d = num("dpr");
                            if d > 0.0 {
                                st.dpr = d;
                            }
                            st.on_resize.clone()
                        };
                        *self.0.shared.view.lock().unwrap() = (w, h);
                        if let Some(f) = cb {
                            f(w, h);
                        }
                    }
                }
                Event::Menu => {
                    let id = v.as_f64().unwrap_or(0.0) as i64;
                    let f = st().menu_handlers.get(&id).cloned();
                    if let Some(f) = f {
                        f();
                    }
                }
                Event::Status => {
                    let id = v.as_f64().unwrap_or(0.0) as i64;
                    let f = st().status_handlers.get(&id).cloned();
                    if let Some(f) = f {
                        f();
                    }
                }
                Event::System => {
                    let v = v.clone();
                    self.note_system(&v);
                }
                Event::Close => {
                    let f = st().on_close.clone();
                    if f.map_or(true, |f| f()) {
                        self.quit();
                    }
                }
                Event::Key => {
                    let id = v.as_f64().unwrap_or(0.0) as i64;
                    let f = st().key_handlers.get(&id).cloned();
                    if let Some(f) = f {
                        f();
                    }
                }
                Event::Aux => {
                    let f = st().on_aux.clone();
                    if let Some(f) = f {
                        f(v.as_f64().unwrap_or(0.0) as i32);
                    }
                }
                Event::Fullscreen => {
                    let on = v.as_bool().unwrap_or(false);
                    self.0.st.borrow_mut().fullscreen = on;
                    let f = st().on_fullscreen.clone();
                    if let Some(f) = f {
                        f(on);
                    }
                }
                Event::Focus => {
                    let on = v.as_bool().unwrap_or(false);
                    self.0.shared.unfocused.store(!on, Ordering::SeqCst);
                    let f = st().on_focus.clone();
                    if let Some(f) = f {
                        f(on);
                    }
                }
                Event::Visible => {
                    let on = v.as_bool().unwrap_or(false);
                    self.0.shared.hidden.store(!on, Ordering::SeqCst);
                    let f = st().on_visible.clone();
                    if let Some(f) = f {
                        f(on);
                    }
                }
                Event::Idle => {
                    let f = st().on_idle.clone();
                    if let Some(f) = f {
                        f(v.as_bool().unwrap_or(false));
                    }
                }
                Event::FileDrag => {
                    let f = st().on_file_drag.clone();
                    if let Some(f) = f {
                        f(v.as_bool().unwrap_or(false));
                    }
                }
                Event::FileDrop => {
                    if Some(m.from) != self.conn_id() {
                        return;
                    }
                    let res = {
                        let mut st = self.0.st.borrow_mut();
                        let max = st.max_drop_bytes;
                        st.drop.apply(v, max)
                    };
                    if let Some((files, x, y)) = res {
                        let f = st().on_file_drop.clone();
                        if let Some(f) = f {
                            f(files, x, y);
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        let n = match self.0.nodes.borrow().get(&(m.id as i32)) {
            Some(n) => n.clone(),
            None => return,
        };
        let born = n.0.borrow().born;
        if m.seq < born {
            log::debug!(
                "caution: session {} dropped stale {} for node {} (event seq {} < node birth {})",
                st().sid,
                m.ev.as_str(),
                m.id,
                m.seq,
                born
            );
            return;
        }
        macro_rules! h {
            ($f:ident) => {{
                let f = n.0.borrow().h.$f.clone();
                f
            }};
        }
        let sv = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let xy = || (num("x"), num("y"));
        match &m.ev {
            Event::Click => {
                if let Some(f) = h!(click) {
                    f()
                }
            }
            Event::SpanClick => {
                if let Some(f) = h!(span_click) {
                    f(v.as_str().unwrap_or(""))
                }
            }
            Event::Toggle => {
                if v.is_object() {
                    let key = sv("key");
                    if !key.is_empty() && n.node_type() == wire::Type::Tree {
                        n.toggle_tree_row(&key);
                    }
                    return;
                }
                let checked = v.as_bool().unwrap_or(false);
                n.echo(wire::PROP_CHECKED, PV::V(Value::Bool(checked)));
                if let Some(f) = h!(toggle) {
                    f(checked)
                }
            }
            Event::Input | Event::Commit => {
                if let Some(x) = v.as_f64() {
                    n.echo(wire::PROP_VALUE, PV::V(Value::from(x)));
                    let f = if m.ev == Event::Input { h!(slide) } else { h!(slide_end) };
                    if let Some(f) = f {
                        f(x)
                    }
                    return;
                }
                let s = v.as_str().unwrap_or("").to_string();
                n.echo(wire::PROP_VALUE, PV::V(Value::String(s.clone())));
                let f = if m.ev == Event::Input { h!(input) } else { h!(commit) };
                if let Some(f) = f {
                    f(&s)
                }
            }
            Event::Submit => {
                let s = v.as_str().unwrap_or("").to_string();
                n.echo(wire::PROP_VALUE, PV::V(Value::String(s.clone())));
                if let Some(f) = h!(submit) {
                    f(&s)
                }
            }
            Event::Nav => {
                if let Some(f) = h!(nav) {
                    f(to_i32(Some(v)))
                }
            }
            Event::Height => {
                if let Some(f) = h!(height) {
                    f(v.as_f64().unwrap_or(0.0))
                }
            }
            Event::Tab => {
                let text = sv("value");
                let shift = v.get("shift").and_then(Value::as_bool).unwrap_or(false);
                n.echo(wire::PROP_VALUE, PV::V(Value::String(text.clone())));
                if let Some(f) = h!(tab) {
                    if !f(shift, &text, to_i32(v.get("caret"))) {
                        let dir = if shift { "-1" } else { "1" };
                        self.0.queue_cmd(n.id(), wire::Cmd::TabOut, Some(PV::V(dir.into())));
                    }
                }
            }
            Event::LargePaste => {
                let res = {
                    let mut st = self.0.st.borrow_mut();
                    let max = st.max_drop_bytes;
                    st.paste.apply(n.id(), v, max)
                };
                if let (Some(text), Some(f)) = (res, h!(large_paste)) {
                    let ins = f(&text);
                    if !ins.is_empty() {
                        self.0.queue_cmd(n.id(), wire::Cmd::Insert, Some(PV::V(ins.into())));
                    }
                }
            }
            Event::VisibleRange => {
                let (start, end) = row_window(to_int(v.get("start")), to_int(v.get("end")));
                {
                    let mut d = n.0.borrow_mut();
                    d.last_start = start;
                    d.last_end = end;
                    d.has_range = true;
                }
                if end >= start {
                    if let Some((rows, meta)) = n.rows_window(start, end) {
                        self.0.queue_rows(n.id(), start, rows, meta, false);
                    }
                }
            }
            Event::Sort => {
                let key = sv("key");
                let asc = v.get("asc").and_then(Value::as_bool).unwrap_or(false);
                n.echo(wire::PROP_SORT_KEY, PV::V(key.clone().into()));
                n.echo(wire::PROP_SORT_DIR, PV::V(if asc { "asc" } else { "desc" }.into()));
                if let Some(f) = h!(sort) {
                    f(&key, asc)
                }
            }
            Event::CellActivate => {
                if let Some(f) = h!(cell_activate) {
                    f(to_i32(v.get("row")), &sv("key"), &sv("col"), &sv("value"))
                }
            }
            Event::RowSelect => {
                if v.is_object() {
                    let idx = to_i32(v.get("row"));
                    let key = sv("key");
                    n.echo(wire::PROP_SELECTED_KEY, PV::V(key.clone().into()));
                    if let Some(f) = h!(row_select_key) {
                        f(&key, idx)
                    }
                    if let Some(f) = h!(row_select) {
                        f(idx)
                    }
                    return;
                }
                let idx = to_i32(Some(v));
                n.echo(wire::PROP_SELECTED, PV::V(Value::from(idx as i64)));
                if let Some(f) = h!(row_select) {
                    f(idx)
                }
            }
            Event::RowActivate => {
                if v.is_object() {
                    let idx = to_i32(v.get("row"));
                    if let Some(f) = h!(row_activate_key) {
                        f(&sv("key"), idx)
                    }
                    if let Some(f) = h!(row_activate) {
                        f(idx)
                    }
                    return;
                }
                if let Some(f) = h!(row_activate) {
                    f(to_i32(Some(v)))
                }
            }
            Event::Select => {
                let idx = to_i32(Some(v));
                n.echo(wire::PROP_SELECTED, PV::V(Value::from(idx as i64)));
                if let Some(f) = h!(select) {
                    f(idx)
                }
            }
            Event::Dismiss => {
                if let Some(f) = h!(dismiss) {
                    f()
                }
            }
            Event::Bounds => {
                let f = n.0.borrow_mut().h.bounds.take();
                if let Some(f) = f {
                    f(num("x"), num("y"), num("w"), num("h"));
                }
            }
            Event::Context => {
                let f = n.0.borrow().h.context.get(&to_int(Some(v))).cloned().flatten();
                if let Some(f) = f {
                    f()
                }
            }
            Event::PopMenu => {
                let f = n.0.borrow().h.pop_menu.get(&to_int(Some(v))).cloned().flatten();
                if let Some(f) = f {
                    f()
                }
            }
            Event::SelContext => {
                if v.is_object() {
                    let f = n.0.borrow().h.selection.get(&to_int(v.get("id"))).cloned().flatten();
                    if let Some(f) = f {
                        f(to_i32(v.get("start")), to_i32(v.get("end")))
                    }
                }
            }
            Event::ColResize => {
                if v.is_object() {
                    if let Some(f) = h!(col_resize) {
                        f(&sv("key"), num("width"))
                    }
                }
            }
            Event::SplitResize => {
                let pos = v.as_f64().unwrap_or(0.0);
                n.echo(wire::PROP_POS, PV::V(Value::from(pos)));
                if let Some(f) = h!(split_resize) {
                    f(pos)
                }
            }
            Event::Pick => {
                if v.is_object() {
                    if let Some(f) = h!(pick) {
                        let target = self.0.nodes.borrow().get(&to_i32(v.get("target"))).cloned();
                        let (x, y) = xy();
                        f(x, y, target)
                    }
                }
            }
            Event::Drag | Event::Drop | Event::RPick | Event::RDrag | Event::RDrop => {
                if v.is_object() {
                    let f = match m.ev {
                        Event::Drag => h!(drag_to),
                        Event::Drop => h!(drop),
                        Event::RPick => h!(rpick),
                        Event::RDrag => h!(rdrag),
                        _ => h!(rdrop),
                    };
                    if let Some(f) = f {
                        let (x, y) = xy();
                        f(x, y)
                    }
                }
            }
            Event::Wheel => {
                if v.is_object() {
                    if let Some(f) = h!(wheel) {
                        f(num("x"), num("y"), num("dx"), num("dy"))
                    }
                }
            }
            Event::TermInput | Event::TermMouse | Event::GridSize | Event::TermFocus => {
                dispatch_term(&n, &m.ev, v)
            }
            _ => {}
        }
    }

    pub(crate) fn note_system(&self, v: &Value) {
        let rm = v.get("rm").and_then(Value::as_bool).unwrap_or(false);
        let scheme = v.get("scheme").and_then(Value::as_str).unwrap_or("").to_string();
        let cb = {
            let mut st = self.0.st.borrow_mut();
            st.reduced_motion = rm;
            if scheme.is_empty() || st.scheme.as_ref().is_some_and(|s| s.as_str() == scheme) {
                return;
            }
            let sc: ColorScheme = serde_json::from_value(Value::String(scheme)).unwrap_or(ColorScheme::Light);
            st.scheme = Some(sc.clone());
            st.on_scheme.clone().map(|f| (f, sc))
        };
        if let Some((f, sc)) = cb {
            f(sc);
        }
    }

    // ---- the session loop -----------------------------------------------------------------

    fn adopt(&self, a: Adopted) {
        let old = self.0.st.borrow_mut().conn.replace((a.id, a.conn.clone()));
        if let Some((oid, oc)) = &old {
            if *oid != a.id {
                oc.close();
            }
        }
        if old.as_ref().map(|o| o.0) != Some(a.id) {
            self.drop_pending();
        }
        self.0.st.borrow_mut().drop.reset();
        let seq = self.0.st.borrow().seq;
        if a.seq >= 0 && a.seq == seq {
            let b = gojson::encode_line(&json!({"t": Msg::Resume.as_str(), "seq": seq}));
            if let Err(e) = a.conn.write_message(&b) {
                log::info!("caution: session {} resume ack failed: {}", self.0.st.borrow().sid, e);
            }
        } else {
            self.send_mount();
        }
        spawn_reader(a.conn.clone(), a.id, self.0.shared.tx.clone());
    }

    pub(crate) fn run(shared: Arc<Shared>, rx: Receiver<Ev>, mount: MountFunc, first: Adopted, init: Init) {
        let s = Session::new(shared.clone(), init);
        s.run_inner(rx, mount, first);
    }

    fn run_inner(&self, rx: Receiver<Ev>, mount: MountFunc, first: Adopted) {
        // requests made in mount go to the first connection
        self.0.st.borrow_mut().conn = Some((first.id, first.conn.clone()));
        let mut root = None;
        self.safely("mount", || root = Some(mount(self)));
        let root = root.unwrap_or_else(|| crash_tree("the app's mount function panicked - see the server log"));
        self.0.st.borrow_mut().root = Some(root.clone());
        self.0.attach(&root);
        self.0.st.borrow_mut().mounted = true;
        // adopt() compares against the current conn; clear it so the first adopt is "new"
        // without dropping requests made during mount (Go: old == c, so no dropPending).
        let first_id = first.id;
        let a = first;
        {
            let st = self.0.st.borrow();
            debug_assert!(st.conn.as_ref().map(|c| c.0) == Some(first_id));
        }
        self.adopt(a);
        self.flush();
        let mut expire: Option<Instant> = None;
        loop {
            if self.0.shared.closing.load(Ordering::SeqCst) {
                break;
            }
            let ev = match expire {
                Some(t) => match rx.recv_timeout(t.saturating_duration_since(Instant::now())) {
                    Ok(ev) => ev,
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None => match rx.recv() {
                    Ok(ev) => ev,
                    Err(_) => break,
                },
            };
            match ev {
                Ev::Msg(m) => {
                    self.safely("event handler", || self.dispatch(m));
                    self.flush();
                }
                Ev::Wake => {
                    self.run_jobs();
                    self.flush();
                }
                Ev::Adopt(a) => {
                    expire = None;
                    log::info!("caution: session {} resumed", self.0.st.borrow().sid);
                    let (vw, vh, dpr, system) = (a.vw, a.vh, a.dpr, a.system.clone());
                    self.adopt(a);
                    if let Some(sys) = system {
                        self.safely("color scheme handler", || self.note_system(&sys));
                    }
                    self.flush();
                    let changed = {
                        let st = self.0.st.borrow();
                        vw > 0.0 && (vw != st.vw || vh != st.vh || dpr > 0.0 && dpr != st.dpr)
                    };
                    if changed {
                        let cb = {
                            let mut st = self.0.st.borrow_mut();
                            st.vw = vw;
                            st.vh = vh;
                            if dpr > 0.0 {
                                st.dpr = dpr;
                            }
                            st.on_resize.clone()
                        };
                        *self.0.shared.view.lock().unwrap() = (vw, vh);
                        if let Some(f) = cb {
                            f(vw, vh);
                            self.flush();
                        }
                    }
                }
                Ev::Dead(id) => {
                    let cur = self.conn_id();
                    if cur != Some(id) {
                        continue;
                    }
                    let c = self.0.st.borrow_mut().conn.take();
                    if let Some((_, c)) = c {
                        c.close();
                    }
                    self.0.st.borrow_mut().drop.reset();
                    self.drop_pending();
                    self.flush();
                    let grace = self.0.st.borrow().grace;
                    expire = Some(Instant::now() + grace);
                    log::info!(
                        "caution: session {} disconnected - resumable for {:?}",
                        self.0.st.borrow().sid,
                        grace
                    );
                }
                Ev::Close => break,
            }
        }
        self.end();
    }

    fn end(&self) {
        self.0.st.borrow_mut().ended = true;
        self.drop_pending();
        let (sid, token) = {
            let st = self.0.st.borrow();
            (st.sid, st.token.clone())
        };
        log::info!("caution: session {} closed", sid);
        crate::server::registry_remove(&token);
        self.0.shared.finish();
        let c = self.0.st.borrow_mut().conn.take();
        if let Some((_, c)) = c {
            c.close();
        }
        // break Node ↔ handler ↔ Session cycles so the tree can be freed
        let root = self.0.st.borrow_mut().root.take();
        if let Some(r) = root {
            clear_handlers(&r);
        }
        self.0.nodes.borrow_mut().clear();
        self.0.pins.borrow_mut().clear();
        self.0.local_jobs.borrow_mut().clear();
        self.0.shared.jobs.lock().unwrap().clear();
    }
}

fn clear_handlers(n: &Node) {
    let kids = {
        let mut d = n.0.borrow_mut();
        d.h = Default::default();
        d.kids.clone()
    };
    for k in &kids {
        clear_handlers(k);
    }
}

pub(crate) fn spawn_reader(conn: Arc<dyn Conn>, id: u64, tx: Sender<Ev>) {
    std::thread::Builder::new()
        .name(format!("caution-read-{id}"))
        .spawn(move || loop {
            match conn.read_message() {
                Ok(b) => match ClientMsg::parse(&b, id) {
                    Some(m) => {
                        if tx.send(Ev::Msg(m)).is_err() {
                            return;
                        }
                    }
                    None => {
                        let _ = tx.send(Ev::Dead(id));
                        return;
                    }
                },
                Err(_) => {
                    let _ = tx.send(Ev::Dead(id));
                    return;
                }
            }
        })
        .expect("caution: spawn reader thread");
}

fn add_fresh<S: Into<String>>(list: &mut Vec<String>, srcs: impl IntoIterator<Item = S>) -> Vec<String> {
    let mut fresh = Vec::new();
    for s in srcs {
        let s = s.into();
        if !list.contains(&s) {
            list.push(s.clone());
            fresh.push(s);
        }
    }
    fresh
}

fn unnumber(n: &Node) {
    let kids = {
        let mut d = n.0.borrow_mut();
        d.id = 0;
        d.kids.clone()
    };
    for k in &kids {
        unnumber(k);
    }
}

pub(crate) fn crash_tree(msg: &str) -> Node {
    node::panel().kids([
        node::label("caution: the app failed to mount")
            .font_size(15.0)
            .weight(600)
            .anchor(A::new().left(24.0).top(24.0)),
        node::label(msg)
            .font_size(13.0)
            .mono()
            .color("#ff6b6b")
            .selectable()
            .anchor(A::new().left(24.0).top(54.0).right(24.0)),
    ])
}

pub(crate) fn panic_message(p: &Box<dyn Any + Send>) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        s.to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic".into()
    }
}

/// Removes an `on_key` binding (Go's returned `remove func()`).
#[derive(Clone)]
pub struct KeyRemover {
    sess: std::rc::Weak<SessInner>,
    id: i64,
}
impl KeyRemover {
    pub fn remove(&self) {
        let Some(inner) = self.sess.upgrade() else { return };
        let s = Session(inner);
        {
            let mut st = s.0.st.borrow_mut();
            if st.key_handlers.remove(&self.id).is_none() {
                return;
            }
            if let Some(keys) = &mut st.keys {
                keys.retain(|k| k.get("id").and_then(Value::as_i64) != Some(self.id));
            }
        }
        s.send_keys();
    }
}

struct SV(Value);
impl Serialize for SV {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        Sorted(&self.0).serialize(s)
    }
}

/// The Go mount map, with keys in sorted order.
#[derive(Serialize)]
struct MountMsg {
    #[serde(skip_serializing_if = "Option::is_none")]
    badge: Option<String>,
    bundle: &'static str,
    #[serde(rename = "closeIntercept", skip_serializing_if = "Option::is_none")]
    close_intercept: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cookies: Option<Vec<String>>,
    #[serde(rename = "fileCap")]
    file_cap: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    focus: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fonts: Option<SV>,
    #[serde(skip_serializing_if = "Option::is_none")]
    idle: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    keys: Option<SV>,
    #[serde(skip_serializing_if = "Option::is_none")]
    loops: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    menu: Option<SV>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metrics: Option<BTreeMap<String, f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    motion: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resources: Option<SV>,
    root: NodeSnap,
    seq: i64,
    sid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    sounds: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<SV>,
    t: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    theme: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

#[derive(Serialize)]
struct PatchMsg<'a> {
    ops: &'a [Op],
    seq: i64,
    t: &'a str,
}

// ---- SessInner: the queue API used by Node --------------------------------------------------

impl SessInner {
    pub(crate) fn queue_set(&self, id: i32, k: &str, v: PV) {
        let mut p = BTreeMap::new();
        p.insert(k.to_string(), v);
        self.ops.borrow_mut().push(Op::Set { id, p });
    }
    pub(crate) fn queue_set_many(&self, id: i32, p: BTreeMap<String, PV>) {
        self.ops.borrow_mut().push(Op::Set { id, p });
    }
    pub(crate) fn queue_cmd(&self, id: i32, cmd: wire::Cmd, value: Option<PV>) {
        self.ops.borrow_mut().push(Op::Cmd { id, cmd, value });
    }
    pub(crate) fn queue_insert(&self, parent: i32, index: i64, n: &Node) {
        self.ops.borrow_mut().push(Op::Insert { parent, index, node: NodeSnap::of(n) });
    }
    pub(crate) fn queue_move(&self, id: i32, parent: i32, index: i64) {
        self.ops.borrow_mut().push(Op::Move { id, parent, index });
    }
    pub(crate) fn queue_remove(&self, id: i32) {
        self.ops.borrow_mut().push(Op::Remove { id });
    }
    pub(crate) fn queue_rows(&self, id: i32, start: i32, rows: Vec<Vec<String>>, meta: Option<Vec<Value>>, reset: bool) {
        self.ops.borrow_mut().push(Op::Rows { id, start, reset, rows, meta });
    }
    pub(crate) fn set_focus(&self, n: &Node) {
        let mut st = self.st.borrow_mut();
        st.focus = Some(n.clone());
        st.focus_pending = true;
    }

    pub(crate) fn attach(self: &Rc<Self>, n: &Node) {
        let kids = {
            let mut d = n.0.borrow_mut();
            let mut st = self.st.borrow_mut();
            if d.id == 0 {
                st.next_id += 1;
                d.id = st.next_id;
            }
            d.born = st.seq + 1;
            d.sess = Some(Rc::downgrade(self));
            if d.wants_focus {
                d.wants_focus = false;
                st.focus = Some(n.clone());
                st.focus_pending = true;
            }
            self.nodes.borrow_mut().insert(d.id, n.clone());
            d.kids.clone()
        };
        for k in &kids {
            self.attach(k);
        }
    }

    pub(crate) fn detach(&self, n: &Node) {
        let kids = {
            let mut d = n.0.borrow_mut();
            self.nodes.borrow_mut().remove(&d.id);
            d.sess = None;
            d.kids.clone()
        };
        {
            let mut st = self.st.borrow_mut();
            if st.focus.as_ref() == Some(n) {
                st.focus = None;
            }
        }
        for k in &kids {
            self.detach(k);
        }
    }
}
