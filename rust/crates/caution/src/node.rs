//! Port of node.go: the retained widget tree.

use crate::gojson::Sorted;
use crate::session::SessInner;
use crate::termgrid::{TermCursor, TermInput, TermMouse, TermRun};
use crate::types::*;
use caution_wire::{self as wire, Event, Type};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::rc::{Rc, Weak};
use std::time::Duration;

/// A prop value. Most are plain JSON; a few Go struct types keep their typed form so they
/// serialise with Go's struct field order.
#[derive(Clone, Debug)]
pub(crate) enum PV {
    V(Value),
    Spans(Vec<Span>),
    Cursor(TermCursor),
    Runs(Vec<TermRun>),
}

impl Serialize for PV {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            PV::V(v) => Sorted(v).serialize(s),
            PV::Spans(x) => x.serialize(s),
            PV::Cursor(x) => x.serialize(s),
            PV::Runs(x) => x.serialize(s),
        }
    }
}

impl PV {
    fn to_value(&self) -> Value {
        match self {
            PV::V(v) => v.clone(),
            other => serde_json::from_slice(&crate::gojson::marshal(other)).unwrap_or(Value::Null),
        }
    }
}

impl From<Value> for PV {
    fn from(v: Value) -> PV {
        PV::V(v)
    }
}

fn f(v: f64) -> PV {
    PV::V(Value::from(v))
}
fn i(v: i64) -> PV {
    PV::V(Value::from(v))
}
fn s(v: impl Into<String>) -> PV {
    PV::V(Value::String(v.into()))
}
fn b(v: bool) -> PV {
    PV::V(Value::Bool(v))
}

/// Go's `same`: only comparable scalars of the same dynamic type are ever equal.
fn same(old: &PV, v: &PV) -> bool {
    match (old, v) {
        (PV::V(Value::Bool(a)), PV::V(Value::Bool(b))) => a == b,
        (PV::V(Value::String(a)), PV::V(Value::String(b))) => a == b,
        // serde_json Numbers compare int-vs-float as different, like Go int vs float64
        (PV::V(Value::Number(a)), PV::V(Value::Number(b))) => a == b,
        (PV::Cursor(a), PV::Cursor(b)) => a == b,
        _ => false,
    }
}

// the client changes these itself, so props may not match what it shows
fn client_owned(k: &str) -> bool {
    matches!(
        k,
        wire::PROP_CHECKED
            | wire::PROP_VALUE
            | wire::PROP_SELECTED
            | wire::PROP_SELECTED_KEY
            | wire::PROP_SORT_KEY
            | wire::PROP_SORT_DIR
            | wire::PROP_POS
    )
}

type F<A> = Option<Rc<A>>;

#[derive(Default)]
pub(crate) struct Handlers {
    pub click: F<dyn Fn()>,
    pub toggle: F<dyn Fn(bool)>,
    pub input: F<dyn Fn(&str)>,
    pub commit: F<dyn Fn(&str)>,
    pub submit: F<dyn Fn(&str)>,
    pub tab: F<dyn Fn(bool, &str, i32) -> bool>,
    pub large_paste: F<dyn Fn(&str) -> String>,
    pub nav: F<dyn Fn(i32)>,
    pub height: F<dyn Fn(f64)>,
    pub span_click: F<dyn Fn(&str)>,
    pub select: F<dyn Fn(i32)>,
    pub dismiss: F<dyn Fn()>,
    pub bounds: Option<Box<dyn FnOnce(f64, f64, f64, f64)>>,
    pub split_resize: F<dyn Fn(f64)>,
    pub rows_fn: F<dyn Fn(i32, i32) -> Vec<Vec<String>>>,
    pub sort: F<dyn Fn(&str, bool)>,
    pub row_select: F<dyn Fn(i32)>,
    pub row_select_key: F<dyn Fn(&str, i32)>,
    pub row_activate: F<dyn Fn(i32)>,
    pub row_activate_key: F<dyn Fn(&str, i32)>,
    pub tree_toggle: F<dyn Fn(&str, bool)>,
    pub cell_activate: F<dyn Fn(i32, &str, &str, &str)>,
    pub slide: F<dyn Fn(f64)>,
    pub slide_end: F<dyn Fn(f64)>,
    pub pick: F<dyn Fn(f64, f64, Option<Node>)>,
    pub drag_to: F<dyn Fn(f64, f64)>,
    pub drop: F<dyn Fn(f64, f64)>,
    pub wheel: F<dyn Fn(f64, f64, f64, f64)>,
    pub rpick: F<dyn Fn(f64, f64)>,
    pub rdrag: F<dyn Fn(f64, f64)>,
    pub rdrop: F<dyn Fn(f64, f64)>,
    pub col_resize: F<dyn Fn(&str, f64)>,
    pub term_input: F<dyn Fn(&TermInput)>,
    pub term_mouse: F<dyn Fn(&TermMouse)>,
    pub term_size: F<dyn Fn(i32, i32)>,
    pub term_focus: F<dyn Fn(bool)>,
    pub context: HashMap<i64, Option<Callback>>,
    pub pop_menu: HashMap<i64, Option<Callback>>,
    pub selection: HashMap<i64, Option<Rc<dyn Fn(i32, i32)>>>,
}

#[derive(Clone)]
pub(crate) struct FlatRow {
    pub key: String,
    pub cells: Vec<String>,
    pub depth: i64,
    pub expandable: bool,
    pub expanded: bool,
}

pub(crate) struct NodeData {
    pub id: i32,
    pub typ: Type,
    pub props: BTreeMap<String, PV>,
    pub kids: Vec<Node>,
    pub parent: Option<Weak<RefCell<NodeData>>>,
    pub sess: Option<Weak<SessInner>>,
    pub born: i64,
    pub h: Handlers,
    pub tree_items: Vec<TreeItem>,
    pub tree_open: HashSet<String>,
    pub tree_flat: Vec<FlatRow>,
    pub last_start: i32,
    pub last_end: i32,
    pub has_range: bool,
    pub wants_focus: bool,
}

/// A retained widget: a cheap clonable handle (see API.md §0.2). `!Send`.
#[derive(Clone)]
pub struct Node(pub(crate) Rc<RefCell<NodeData>>);

/// A non-owning node reference, for handlers that capture their own node.
#[derive(Clone)]
pub struct WeakNode(Weak<RefCell<NodeData>>);
impl WeakNode {
    pub fn upgrade(&self) -> Option<Node> {
        self.0.upgrade().map(Node)
    }
}

impl PartialEq for Node {
    fn eq(&self, o: &Node) -> bool {
        Rc::ptr_eq(&self.0, &o.0)
    }
}
impl Eq for Node {}
impl Hash for Node {
    fn hash<H: Hasher>(&self, h: &mut H) {
        (Rc::as_ptr(&self.0) as usize).hash(h)
    }
}
impl From<&Node> for Node {
    fn from(n: &Node) -> Node {
        n.clone()
    }
}
impl fmt::Debug for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let d = self.0.borrow();
        write!(f, "Node#{}({})", d.id, d.typ.as_str())
    }
}

pub(crate) fn new_node(typ: Type) -> Node {
    Node(Rc::new(RefCell::new(NodeData {
        id: 0,
        typ,
        props: BTreeMap::new(),
        kids: Vec::new(),
        parent: None,
        sess: None,
        born: 0,
        h: Handlers::default(),
        tree_items: Vec::new(),
        tree_open: HashSet::new(),
        tree_flat: Vec::new(),
        last_start: 0,
        last_end: 0,
        has_range: false,
        wants_focus: false,
    })))
}

fn strings<S: Into<String>>(it: impl IntoIterator<Item = S>) -> Value {
    Value::Array(it.into_iter().map(|s| Value::String(s.into())).collect())
}

// ---- constructors -------------------------------------------------------------------------

pub fn panel() -> Node {
    new_node(Type::Panel)
}
pub fn label(text: impl Into<String>) -> Node {
    new_node(Type::Label).set(wire::PROP_TEXT, s(text))
}
pub fn button(label: impl Into<String>) -> Node {
    new_node(Type::Button).set(wire::PROP_LABEL, s(label))
}
pub fn vstack() -> Node {
    new_node(Type::VStack)
}
pub fn hstack() -> Node {
    new_node(Type::HStack)
}
pub fn dock_panel() -> Node {
    new_node(Type::Dock)
}
pub fn flow() -> Node {
    new_node(Type::Flow)
}
pub fn scroll() -> Node {
    new_node(Type::Scroll)
}
pub fn checkbox(label: impl Into<String>, checked: bool) -> Node {
    new_node(Type::Checkbox).set(wire::PROP_LABEL, s(label)).set(wire::PROP_CHECKED, b(checked))
}
pub fn icon_button(icon: Icon, label: impl Into<String>) -> Node {
    let label = label.into();
    button(label.clone()).set(wire::PROP_ICON, s(icon.0.into_owned())).tip(label)
}
pub fn text_field(value: impl Into<String>) -> Node {
    new_node(Type::TextField).set(wire::PROP_VALUE, s(value))
}
pub fn textarea(value: impl Into<String>) -> Node {
    new_node(Type::TextArea).set(wire::PROP_VALUE, s(value))
}
pub fn image(src: impl Into<String>) -> Node {
    new_node(Type::Image).set(wire::PROP_SRC, s(src))
}
pub fn select<S: Into<String>>(options: impl IntoIterator<Item = S>, selected: i32) -> Node {
    new_node(Type::Select)
        .set(wire::PROP_OPTIONS, PV::V(strings(options)))
        .set(wire::PROP_SELECTED, i(selected as i64))
}
pub fn progress(value: f64) -> Node {
    new_node(Type::Progress).set(wire::PROP_VALUE, f(value))
}
pub fn slider(min: f64, max: f64, value: f64) -> Node {
    new_node(Type::Slider)
        .set(wire::PROP_MIN, f(min))
        .set(wire::PROP_MAX, f(max))
        .set(wire::PROP_VALUE, f(value))
}
pub fn radio<S: Into<String>>(options: impl IntoIterator<Item = S>, selected: i32) -> Node {
    new_node(Type::Radio)
        .set(wire::PROP_OPTIONS, PV::V(strings(options)))
        .set(wire::PROP_SELECTED, i(selected as i64))
}
pub fn tab_bar<S: Into<String>>(options: impl IntoIterator<Item = S>, selected: i32) -> Node {
    new_node(Type::Tabs)
        .set(wire::PROP_OPTIONS, PV::V(strings(options)))
        .set(wire::PROP_SELECTED, i(selected as i64))
}
pub fn dialog(title: impl Into<String>) -> Node {
    new_node(Type::Dialog).set(wire::PROP_TITLE, s(title)).anchor(A::FILL)
}
pub fn hsplit() -> Node {
    new_node(Type::Split).set(wire::PROP_AXIS, s("h"))
}
pub fn vsplit() -> Node {
    new_node(Type::Split).set(wire::PROP_AXIS, s("v"))
}
pub fn shader(fx: FX) -> Node {
    let sh = new_node(Type::Shader).set(wire::PROP_FRAG, s(fx.frag));
    if fx.animate {
        sh.set(wire::PROP_ANIMATE, b(true));
    }
    if !fx.uniforms.is_empty() {
        sh.set(wire::PROP_UNIFORMS, PV::V(uniforms_value(&fx.uniforms)));
    }
    sh
}
pub fn glass() -> Node {
    new_node(Type::Glass)
}
pub fn veil() -> Node {
    new_node(Type::Veil).anchor(A::FILL)
}
pub fn rich_text(spans: impl IntoIterator<Item = Span>) -> Node {
    new_node(Type::RichText).set(wire::PROP_SPANS, PV::Spans(spans.into_iter().collect()))
}
pub fn grid(cols: impl IntoIterator<Item = GridCol>) -> Node {
    new_node(Type::Grid).set_columns(cols)
}
pub fn table(cols: impl IntoIterator<Item = Col>, row_count: i32) -> Node {
    let n = new_node(Type::Table)
        .set(wire::PROP_COLUMNS, PV::V(col_specs(cols)))
        .set(wire::PROP_ROW_COUNT, i(row_count as i64));
    n.subscribe(Event::VisibleRange)
}
pub fn tree(cols: impl IntoIterator<Item = Col>, items: Vec<TreeItem>) -> Node {
    let n = new_node(Type::Tree).set(wire::PROP_COLUMNS, PV::V(col_specs(cols)));
    n.set_tree_items(items);
    n.subscribe(Event::VisibleRange);
    n.subscribe(Event::Toggle)
}
pub fn term_grid() -> Node {
    new_node(Type::TermGrid)
}

fn uniforms_value(u: &BTreeMap<String, f64>) -> Value {
    Value::Object(u.iter().map(|(k, v)| (k.clone(), Value::from(*v))).collect())
}

fn fx_props(fx: &FX) -> Value {
    let mut m = Map::new();
    m.insert("frag".into(), Value::String(fx.frag.clone()));
    if fx.animate {
        m.insert("animate".into(), Value::Bool(true));
    }
    if !fx.uniforms.is_empty() {
        m.insert("uniforms".into(), uniforms_value(&fx.uniforms));
    }
    Value::Object(m)
}

fn col_specs(cols: impl IntoIterator<Item = Col>) -> Value {
    Value::Array(
        cols.into_iter()
            .map(|c| {
                let mut m = Map::new();
                m.insert("key".into(), Value::String(c.key));
                m.insert("title".into(), Value::String(c.title));
                if c.width > 0.0 {
                    m.insert("width".into(), Value::from(c.width));
                } else if c.weight > 0.0 {
                    m.insert("weight".into(), Value::from(c.weight));
                }
                if c.kind != ColKind::Text {
                    m.insert("kind".into(), Value::String(c.kind.as_str().into()));
                }
                Value::Object(m)
            })
            .collect(),
    )
}

fn context_specs(items: impl IntoIterator<Item = ContextItem>) -> (Value, HashMap<i64, Option<Callback>>) {
    let mut specs = Vec::new();
    let mut handlers = HashMap::new();
    let mut id = 0i64;
    for it in items {
        if it.sep {
            specs.push(json!({"sep": true}));
            continue;
        }
        id += 1;
        let mut m = Map::new();
        m.insert("id".into(), Value::from(id));
        m.insert("title".into(), Value::String(it.title));
        if it.checked {
            m.insert("checked".into(), Value::Bool(true));
        }
        if it.disabled {
            m.insert("disabled".into(), Value::Bool(true));
        }
        specs.push(Value::Object(m));
        handlers.insert(id, it.on_pick);
    }
    (Value::Array(specs), handlers)
}

pub(crate) const MAX_ROW_WINDOW: i64 = 4096;

pub(crate) fn row_window(start: i64, end: i64) -> (i32, i32) {
    let start = start.max(0).min(i32::MAX as i64 - MAX_ROW_WINDOW);
    let end = end.max(start - 1).min(start + MAX_ROW_WINDOW - 1);
    (start as i32, end as i32)
}

/// Longest strictly increasing subsequence of `seq`, as indices (Go `increasingRun`).
fn increasing_run(seq: &[usize]) -> Vec<usize> {
    let mut tails: Vec<usize> = Vec::new();
    let mut prev = vec![usize::MAX; seq.len()];
    for (i, &v) in seq.iter().enumerate() {
        let j = tails.partition_point(|&t| seq[t] < v);
        if j > 0 {
            prev[i] = tails[j - 1];
        }
        if j == tails.len() {
            tails.push(i);
        } else {
            tails[j] = i;
        }
    }
    let mut out = vec![0; tails.len()];
    if let Some(&last) = tails.last() {
        let mut k = last;
        for slot in out.iter_mut().rev() {
            *slot = k;
            k = prev[k];
        }
    }
    out
}

macro_rules! on {
    ($(#[$m:meta])* $name:ident, $field:ident, $ev:ident, ($($a:ty),*) $(-> $r:ty)?) => {
        $(#[$m])*
        pub fn $name(&self, f: impl Fn($($a),*) $(-> $r)? + 'static) -> Node {
            self.0.borrow_mut().h.$field = Some(Rc::new(f));
            self.subscribe(Event::$ev)
        }
    };
}

macro_rules! flag {
    ($($name:ident => $prop:expr),* $(,)?) => {
        $(pub fn $name(&self) -> Node { self.set($prop, b(true)) })*
    };
}
macro_rules! num {
    ($($name:ident => $prop:expr),* $(,)?) => {
        $(pub fn $name(&self, v: f64) -> Node { self.set($prop, f(v)) })*
    };
}
macro_rules! text {
    ($($name:ident => $prop:expr),* $(,)?) => {
        $(pub fn $name(&self, v: impl Into<String>) -> Node { self.set($prop, s(v)) })*
    };
}

impl Node {
    // ---- internals --------------------------------------------------------------------------

    pub(crate) fn sess(&self) -> Option<Rc<SessInner>> {
        self.0.borrow().sess.as_ref().and_then(|w| w.upgrade())
    }

    pub(crate) fn set(&self, k: &str, v: PV) -> Node {
        let (id, sess) = {
            let mut d = self.0.borrow_mut();
            if let Some(old) = d.props.get(k) {
                if !client_owned(k) && same(old, &v) {
                    return self.clone();
                }
            }
            d.props.insert(k.to_string(), v.clone());
            (d.id, d.sess.as_ref().and_then(|w| w.upgrade()))
        };
        if let Some(s) = sess {
            s.queue_set(id, k, v);
        }
        self.clone()
    }

    pub(crate) fn set_many(&self, p: BTreeMap<String, PV>) -> Node {
        if p.is_empty() {
            return self.clone();
        }
        let (id, sess) = {
            let mut d = self.0.borrow_mut();
            for (k, v) in &p {
                d.props.insert(k.clone(), v.clone());
            }
            (d.id, d.sess.as_ref().and_then(|w| w.upgrade()))
        };
        if let Some(s) = sess {
            s.queue_set_many(id, p);
        }
        self.clone()
    }

    pub(crate) fn echo(&self, k: &str, v: PV) {
        self.0.borrow_mut().props.insert(k.to_string(), v);
    }

    pub(crate) fn subscribe(&self, ev: Event) -> Node {
        let name = ev.as_str().to_string();
        let mut on: Vec<Value> = match self.0.borrow().props.get(wire::PROP_ON) {
            Some(PV::V(Value::Array(a))) => a.clone(),
            _ => Vec::new(),
        };
        if on.iter().any(|e| e.as_str() == Some(name.as_str())) {
            return self.clone();
        }
        on.push(Value::String(name));
        self.set(wire::PROP_ON, PV::V(Value::Array(on)))
    }

    fn queue_cmd(&self, cmd: wire::Cmd, value: Option<PV>) {
        if let Some(s) = self.sess() {
            s.queue_cmd(self.id(), cmd, value);
        }
    }

    pub(crate) fn unlink(&self) {
        let parent = self.0.borrow_mut().parent.take().and_then(|w| w.upgrade());
        if let Some(p) = parent {
            p.borrow_mut().kids.retain(|k| !Rc::ptr_eq(&k.0, &self.0));
        }
    }

    // ---- tree -------------------------------------------------------------------------------

    /// Wire id; 0 while detached.
    pub fn id(&self) -> i32 {
        self.0.borrow().id
    }
    /// The session this node is attached to.
    pub fn session(&self) -> Option<crate::Session> {
        self.sess().map(crate::Session)
    }
    pub fn downgrade(&self) -> WeakNode {
        WeakNode(Rc::downgrade(&self.0))
    }

    /// Appends `child`, returning the **child** (as in Go).
    pub fn add(&self, child: impl Into<Node>) -> Node {
        let len = self.0.borrow().kids.len();
        self.insert(len, child)
    }

    pub fn insert(&self, i: usize, child: impl Into<Node>) -> Node {
        let child = child.into();
        let mut p = Some(self.clone());
        while let Some(n) = p {
            if n == child {
                panic!("caution: cannot add a node under itself");
            }
            p = n.parent();
        }
        let my = self.sess();
        let theirs = child.sess();
        let moving = matches!((&my, &theirs), (Some(a), Some(b)) if Rc::ptr_eq(a, b));
        if moving {
            child.unlink();
        } else if child.parent().is_some() {
            child.remove();
        }
        let i = {
            let mut d = self.0.borrow_mut();
            let i = i.min(d.kids.len());
            d.kids.insert(i, child.clone());
            i
        };
        child.0.borrow_mut().parent = Some(Rc::downgrade(&self.0));
        if let Some(s) = my {
            if moving {
                s.queue_move(child.id(), self.id(), i as i64);
            } else {
                s.attach(&child);
                s.queue_insert(self.id(), i as i64, &child);
            }
        }
        child
    }

    pub fn kids<N: Into<Node>>(&self, kids: impl IntoIterator<Item = N>) -> Node {
        for k in kids {
            self.add(k);
        }
        self.clone()
    }

    /// Makes the children exactly `want`, with the fewest moves (Go `SetKids`).
    pub fn set_kids<N: Into<Node>>(&self, want: impl IntoIterator<Item = N>) -> Node {
        let want: Vec<Node> = want.into_iter().map(Into::into).collect();
        let mut wanted = HashSet::with_capacity(want.len());
        for k in &want {
            if !wanted.insert(k.clone()) {
                panic!("caution: SetKids got the same node twice");
            }
        }
        for k in self.children() {
            if !wanted.contains(&k) {
                k.remove();
            }
        }
        let at: HashMap<Node, usize> =
            self.0.borrow().kids.iter().enumerate().map(|(i, k)| (k.clone(), i)).collect();
        let (mut seq, mut idx) = (Vec::new(), Vec::new());
        for (i, k) in want.iter().enumerate() {
            if let Some(&p) = at.get(k) {
                seq.push(p);
                idx.push(i);
            }
        }
        let stay: HashSet<Node> = increasing_run(&seq).into_iter().map(|j| want[idx[j]].clone()).collect();
        let index_of = |n: &Node| self.0.borrow().kids.iter().position(|k| k == n);
        for (i, k) in want.iter().enumerate() {
            if stay.contains(k) {
                continue;
            }
            let mut pos = 0;
            if i > 0 {
                pos = index_of(&want[i - 1]).map_or(0, |p| p + 1);
            }
            if let Some(c) = index_of(k) {
                if c < pos {
                    pos -= 1;
                }
            }
            self.insert(pos, k);
        }
        self.clone()
    }

    pub fn remove(&self) {
        self.unlink();
        if let Some(s) = self.sess() {
            s.queue_remove(self.id());
            s.detach(self);
        }
    }

    pub fn clear(&self) -> Node {
        for k in self.children() {
            k.remove();
        }
        self.clone()
    }

    pub fn parent(&self) -> Option<Node> {
        self.0.borrow().parent.as_ref().and_then(|w| w.upgrade()).map(Node)
    }
    pub fn children(&self) -> Vec<Node> {
        self.0.borrow().kids.clone()
    }
    pub fn node_type(&self) -> Type {
        self.0.borrow().typ.clone()
    }

    // ---- props ------------------------------------------------------------------------------

    /// The prop value, `Null` when absent (Go `nil`).
    pub fn prop(&self, k: &str) -> Value {
        self.0.borrow().props.get(k).map_or(Value::Null, PV::to_value)
    }
    pub fn prop_str(&self, k: &str) -> Option<String> {
        match self.0.borrow().props.get(k) {
            Some(PV::V(Value::String(s))) => Some(s.clone()),
            _ => None,
        }
    }
    /// Floats only, like Go `.(float64)`.
    pub fn prop_f64(&self, k: &str) -> Option<f64> {
        match self.0.borrow().props.get(k) {
            Some(PV::V(Value::Number(n))) if n.is_f64() => n.as_f64(),
            _ => None,
        }
    }
    /// Integers only, like Go `.(int)`.
    pub fn prop_i64(&self, k: &str) -> Option<i64> {
        match self.0.borrow().props.get(k) {
            Some(PV::V(Value::Number(n))) if !n.is_f64() => n.as_i64(),
            _ => None,
        }
    }
    pub fn prop_bool(&self, k: &str) -> Option<bool> {
        match self.0.borrow().props.get(k) {
            Some(PV::V(Value::Bool(b))) => Some(*b),
            _ => None,
        }
    }
    pub fn prop_strings(&self, k: &str) -> Option<Vec<String>> {
        match self.0.borrow().props.get(k) {
            Some(PV::V(Value::Array(a))) => a.iter().map(|v| v.as_str().map(String::from)).collect(),
            _ => None,
        }
    }
    /// Go `Prop("spans").([]Span)`.
    pub fn spans(&self) -> Option<Vec<Span>> {
        match self.0.borrow().props.get(wire::PROP_SPANS) {
            Some(PV::Spans(s)) => Some(s.clone()),
            _ => None,
        }
    }
    pub fn prop_keys(&self) -> Vec<String> {
        self.0.borrow().props.keys().cloned().collect()
    }
    pub fn set_prop(&self, k: &str, v: impl Into<Value>) -> Node {
        self.set(k, PV::V(v.into()))
    }

    // ---- layout -----------------------------------------------------------------------------

    pub fn anchor(&self, a: A) -> Node {
        let mut m = Map::new();
        for (k, v) in [
            ("left", a.left),
            ("right", a.right),
            ("top", a.top),
            ("bottom", a.bottom),
            ("centerX", a.center_x),
            ("centerY", a.center_y),
        ] {
            if let Some(v) = v {
                m.insert(k.into(), Value::from(v));
            }
        }
        self.set(wire::PROP_ANCHORS, PV::V(Value::Object(m)))
    }
    pub fn frame(&self, x: f64, y: f64, w: f64, h: f64) -> Node {
        self.set(wire::PROP_FRAME, PV::V(json!([x, y, w, h])))
    }
    pub fn dock(&self, side: Dock) -> Node {
        self.set(wire::PROP_DOCK, s(side.as_str()))
    }
    pub fn fill(&self, weight: f64) -> Node {
        self.set(wire::PROP_STACK, PV::V(json!({"kind": "fill", "weight": weight})))
    }
    pub fn fixed(&self, px: f64) -> Node {
        self.set(wire::PROP_STACK, PV::V(json!({"kind": "fixed", "px": px})))
    }
    pub fn align(&self, a: Align) -> Node {
        self.set(wire::PROP_ALIGN, s(a.as_str()))
    }
    pub fn span(&self, cols: i32) -> Node {
        self.set(wire::PROP_SPAN, i(cols as i64))
    }
    pub fn set_columns(&self, cols: impl IntoIterator<Item = GridCol>) -> Node {
        let arr = cols
            .into_iter()
            .map(|c| {
                let mut m = Map::new();
                if c.px > 0.0 {
                    m.insert("kind".into(), "fixed".into());
                    m.insert("px".into(), Value::from(c.px));
                } else if c.weight > 0.0 {
                    m.insert("kind".into(), "fill".into());
                    m.insert("weight".into(), Value::from(c.weight));
                } else {
                    m.insert("kind".into(), "content".into());
                }
                if let Some(a) = c.align {
                    m.insert("align".into(), a.as_str().into());
                }
                Value::Object(m)
            })
            .collect();
        self.set(wire::PROP_COLUMNS, PV::V(Value::Array(arr)))
    }
    pub fn card_size(&self, w: f64, h: f64) -> Node {
        self.set(wire::PROP_CARD_WIDTH, f(w)).set(wire::PROP_CARD_HEIGHT, f(h))
    }
    pub fn split_min(&self, first: f64, second: f64) -> Node {
        self.set(wire::PROP_MIN_A, f(first)).set(wire::PROP_MIN_B, f(second))
    }
    num! {
        w => wire::PROP_WIDTH, h => wire::PROP_HEIGHT, pad => wire::PROP_PADDING,
        gap => wire::PROP_SPACING, dock_gap => wire::PROP_GAP, col_gap => wire::PROP_COL_GAP,
        row_gap => wire::PROP_ROW_GAP, inset_bottom => wire::PROP_INSET_BOTTOM,
        split_pos => wire::PROP_POS, radius => wire::PROP_RADIUS, font_size => wire::PROP_SIZE,
        step => wire::PROP_STEP, set_progress => wire::PROP_VALUE, row_height => wire::PROP_ROW_HEIGHT,
    }
    flag! {
        clips => wire::PROP_CLIPS, stick_bottom => wire::PROP_STICK_BOTTOM,
        split_pin_end => wire::PROP_PIN_END, window_drag => wire::PROP_WINDOW_DRAG,
        no_fade => wire::PROP_NO_FADE, italic => wire::PROP_ITALIC, mono => wire::PROP_MONO,
        sensitive => wire::PROP_SENSITIVE, selectable => wire::PROP_SELECTABLE,
        click_through => wire::PROP_CLICK_THROUGH, single_line => wire::PROP_SINGLE_LINE,
        primary => wire::PROP_PRIMARY, default_ => wire::PROP_DEFAULT, wrap => wire::PROP_WRAP,
        enter_sends => wire::PROP_ENTER_SENDS,
    }
    text! {
        bg => wire::PROP_BG, color => wire::PROP_COLOR, set_color => wire::PROP_COLOR,
        hover_fill => wire::PROP_HOVER_FILL, font => wire::PROP_FONT, tip => wire::PROP_TIP,
        sound => wire::PROP_SOUND, set_text => wire::PROP_TEXT, set_label => wire::PROP_LABEL,
        placeholder => wire::PROP_PLACEHOLDER, set_value => wire::PROP_VALUE, alt => wire::PROP_ALT,
        set_src => wire::PROP_SRC, set_selected_key => wire::PROP_SELECTED_KEY,
    }

    // ---- look -------------------------------------------------------------------------------

    pub fn border(&self, c: impl Into<String>, width: f64) -> Node {
        self.set(wire::PROP_BORDER_COLOR, s(c)).set(wire::PROP_BORDER_WIDTH, f(width))
    }
    pub fn radius_corners(&self, tl: f64, tr: f64, br: f64, bl: f64) -> Node {
        self.set(wire::PROP_RADIUS, PV::V(json!({"tl": tl, "tr": tr, "br": br, "bl": bl})))
    }
    pub fn shadow(&self, blur: f64, dx: f64, dy: f64, c: impl Into<String>) -> Node {
        let c: String = c.into();
        self.set(wire::PROP_SHADOW, PV::V(json!({"blur": blur, "dx": dx, "dy": dy, "color": c})))
    }
    pub fn effect(&self, fx: FX) -> Node {
        self.set(wire::PROP_EFFECT, PV::V(fx_props(&fx)))
    }
    pub fn clear_effect(&self) -> Node {
        self.set(wire::PROP_EFFECT, PV::V(Value::Null))
    }
    pub fn set_uniforms<K: Into<String>>(&self, u: impl IntoIterator<Item = (K, f64)>) -> Node {
        let add: BTreeMap<String, f64> = u.into_iter().map(|(k, v)| (k.into(), v)).collect();
        let (id, sess) = {
            let mut d = self.0.borrow_mut();
            let mut merged = match d.props.get(wire::PROP_UNIFORMS) {
                Some(PV::V(Value::Object(m))) => m.clone(),
                _ => Map::new(),
            };
            for (k, v) in &add {
                merged.insert(k.clone(), Value::from(*v));
            }
            d.props.insert(wire::PROP_UNIFORMS.into(), PV::V(Value::Object(merged)));
            (d.id, d.sess.as_ref().and_then(|w| w.upgrade()))
        };
        if let Some(s) = sess {
            s.queue_set(id, wire::PROP_UNIFORMS, PV::V(uniforms_value(&add)));
        }
        self.clone()
    }
    pub fn set_uniform(&self, k: impl Into<String>, v: f64) -> Node {
        self.set_uniforms([(k.into(), v)])
    }
    pub fn fade_in(&self, d: Duration) -> Node {
        self.set(wire::PROP_FADE_IN, i(d.as_millis() as i64))
    }
    pub fn fade_out(&self, d: Duration) -> Node {
        self.set(wire::PROP_FADE_OUT, i(d.as_millis() as i64))
    }
    pub fn slide_in(&self, d: Duration) -> Node {
        self.set(wire::PROP_SLIDE_IN, i(d.as_millis() as i64))
    }
    pub fn slide_out(&self, d: Duration) -> Node {
        self.set(wire::PROP_SLIDE_OUT, i(d.as_millis() as i64))
    }
    pub fn mouse_cursor(&self, c: MouseCursor) -> Node {
        self.set(wire::PROP_MOUSE_CURSOR, s(c.as_str()))
    }
    pub fn fit(&self, mode: Fit) -> Node {
        self.set(wire::PROP_FIT, s(mode.as_str()))
    }

    // ---- text -------------------------------------------------------------------------------

    pub fn weight(&self, w: i32) -> Node {
        self.set(wire::PROP_WEIGHT, i(w as i64))
    }
    pub fn set_spans(&self, spans: impl IntoIterator<Item = Span>) -> Node {
        self.set(wire::PROP_SPANS, PV::Spans(spans.into_iter().collect()))
    }
    pub fn set_checked(&self, v: bool) -> Node {
        self.set(wire::PROP_CHECKED, b(v))
    }
    pub fn set_disabled(&self, v: bool) -> Node {
        self.set(wire::PROP_DISABLED, b(v))
    }
    pub fn rows(&self, lines: i32) -> Node {
        self.set(wire::PROP_ROWS, i(lines as i64))
    }
    pub fn max_rows(&self, lines: i32) -> Node {
        self.set(wire::PROP_MAX_ROWS, i(lines as i64))
    }
    pub fn nav_keys(&self, on: bool) -> Node {
        self.set(wire::PROP_NAV_KEYS, b(on))
    }
    pub fn debounce(&self, d: Duration) -> Node {
        self.set(wire::PROP_DEBOUNCE, f(d.as_nanos() as f64 / 1e6))
    }
    pub fn set_value_now(&self, v: impl Into<String>) -> Node {
        let v = v.into();
        self.echo(wire::PROP_VALUE, s(v.clone()));
        self.queue_cmd(wire::Cmd::Value, Some(s(v)));
        self.clone()
    }
    pub fn clear_value(&self) -> Node {
        self.echo(wire::PROP_VALUE, s(""));
        self.queue_cmd(wire::Cmd::Clear, None);
        self.clone()
    }

    // ---- commands ---------------------------------------------------------------------------

    pub fn focus(&self) -> Node {
        match self.sess() {
            None => self.0.borrow_mut().wants_focus = true,
            Some(s) => s.set_focus(self),
        }
        self.clone()
    }
    /// Asks the client for this node's laid-out bounds; `f` runs once.
    pub fn bounds(&self, f: impl FnOnce(f64, f64, f64, f64) + 'static) {
        self.0.borrow_mut().h.bounds = Some(Box::new(f));
        self.queue_cmd(wire::Cmd::Bounds, None);
    }
    pub fn reveal(&self) -> Node {
        self.queue_cmd(wire::Cmd::Reveal, None);
        self.clone()
    }

    // ---- events -----------------------------------------------------------------------------

    on!(on_click, click, Click, ());
    on!(on_span_click, span_click, SpanClick, (&str));
    on!(on_toggle, toggle, Toggle, (bool));
    on!(on_input, input, Input, (&str));
    on!(on_commit, commit, Commit, (&str));
    on!(on_submit, submit, Submit, (&str));
    on!(on_nav, nav, Nav, (i32));
    on!(on_height, height, Height, (f64));
    on!(on_tab, tab, Tab, (bool, &str, i32) -> bool);
    on!(on_large_paste, large_paste, LargePaste, (&str) -> String);
    on!(on_select, select, Select, (i32));
    on!(on_dismiss, dismiss, Dismiss, ());
    on!(on_split_resize, split_resize, SplitResize, (f64));
    on!(on_slide, slide, Input, (f64));
    on!(on_slide_end, slide_end, Commit, (f64));
    on!(on_pick, pick, Pick, (f64, f64, Option<Node>));
    on!(on_drag_to, drag_to, Drag, (f64, f64));
    on!(on_drop, drop, Drop, (f64, f64));
    on!(on_wheel, wheel, Wheel, (f64, f64, f64, f64));
    on!(on_right_pick, rpick, RPick, (f64, f64));
    on!(on_right_drag_to, rdrag, RDrag, (f64, f64));
    on!(on_right_drop, rdrop, RDrop, (f64, f64));
    on!(on_sort, sort, Sort, (&str, bool));
    on!(on_row_select, row_select, RowSelect, (i32));
    on!(on_row_select_key, row_select_key, RowSelect, (&str, i32));
    on!(on_row_activate, row_activate, RowActivate, (i32));
    on!(on_row_activate_key, row_activate_key, RowActivate, (&str, i32));
    on!(on_col_resize, col_resize, ColResize, (&str, f64));
    on!(on_cell_activate, cell_activate, CellActivate, (i32, &str, &str, &str));
    on!(on_term_input, term_input, TermInput, (&TermInput));
    on!(on_term_mouse, term_mouse, TermMouse, (&TermMouse));
    on!(on_term_focus, term_focus, TermFocus, (bool));
    on!(on_grid_size, term_size, GridSize, (i32, i32));

    pub fn context(&self, items: impl IntoIterator<Item = ContextItem>) -> Node {
        let (specs, handlers) = context_specs(items);
        self.0.borrow_mut().h.context = handlers;
        self.set(wire::PROP_CONTEXT, PV::V(specs));
        self.subscribe(Event::Context)
    }
    pub fn pop_menu(&self, items: impl IntoIterator<Item = ContextItem>) -> Node {
        let (specs, handlers) = context_specs(items);
        self.0.borrow_mut().h.pop_menu = handlers;
        self.set(wire::PROP_POP_MENU, PV::V(specs));
        self.subscribe(Event::PopMenu)
    }
    pub fn selection_context(&self, items: impl IntoIterator<Item = SelectionItem>) -> Node {
        let mut specs = Vec::new();
        let mut handlers = HashMap::new();
        let mut id = 0i64;
        for it in items {
            if it.sep {
                specs.push(json!({"sep": true}));
                continue;
            }
            id += 1;
            specs.push(json!({"id": id, "title": it.title}));
            handlers.insert(id, it.on_pick);
        }
        self.0.borrow_mut().h.selection = handlers;
        self.set(wire::PROP_SELECTION_CONTEXT, PV::V(Value::Array(specs)));
        self.subscribe(Event::SelContext)
    }

    // ---- table / tree -----------------------------------------------------------------------

    pub fn rows_func(&self, f: impl Fn(i32, i32) -> Vec<Vec<String>> + 'static) -> Node {
        self.0.borrow_mut().h.rows_fn = Some(Rc::new(f));
        self.clone()
    }
    pub fn sort_by(&self, key: impl Into<String>, dir: SortDir) -> Node {
        self.set(wire::PROP_SORT_KEY, s(key)).set(wire::PROP_SORT_DIR, s(dir.as_str()))
    }
    pub fn row_key(&self, col: i32) -> Node {
        self.set(wire::PROP_ROW_KEY, i(col as i64))
    }
    pub fn set_row_count(&self, c: i32) -> Node {
        self.set(wire::PROP_ROW_COUNT, i(c as i64));
        self.refresh_rows()
    }
    pub fn set_selected(&self, row: i32) -> Node {
        self.set(wire::PROP_SELECTED, i(row as i64))
    }
    pub fn refresh_rows(&self) -> Node {
        let (sess, range) = {
            let d = self.0.borrow();
            (d.sess.as_ref().and_then(|w| w.upgrade()), d.has_range.then_some((d.last_start, d.last_end)))
        };
        if let (Some(s), Some((start, end))) = (sess, range) {
            if let Some((rows, meta)) = self.rows_window(start, end) {
                s.queue_rows(self.id(), start, rows, meta, true);
            }
        }
        self.clone()
    }

    pub(crate) fn rows_window(&self, start: i32, end: i32) -> Option<(Vec<Vec<String>>, Option<Vec<Value>>)> {
        let mut end = end;
        if let Some(count) = self.prop_i64(wire::PROP_ROW_COUNT) {
            end = (end as i64).min(count - 1).max(start as i64 - 1) as i32;
        }
        if self.0.borrow().typ == Type::Tree {
            let (r, m) = self.tree_rows_window(start, end);
            return Some((r, Some(m)));
        }
        let f = self.0.borrow().h.rows_fn.clone()?;
        Some((f(start, end), None))
    }

    pub fn set_tree_items(&self, items: Vec<TreeItem>) -> Node {
        self.0.borrow_mut().tree_items = items;
        self.reflatten();
        self.refresh_rows()
    }
    pub fn on_row_toggle(&self, f: impl Fn(&str, bool) + 'static) -> Node {
        self.0.borrow_mut().h.tree_toggle = Some(Rc::new(f));
        self.clone()
    }
    pub fn expand<S: AsRef<str>>(&self, keys: impl IntoIterator<Item = S>) -> Node {
        {
            let mut d = self.0.borrow_mut();
            for k in keys {
                d.tree_open.insert(k.as_ref().to_string());
            }
        }
        self.reflatten();
        self.refresh_rows()
    }
    pub fn collapse<S: AsRef<str>>(&self, keys: impl IntoIterator<Item = S>) -> Node {
        {
            let mut d = self.0.borrow_mut();
            for k in keys {
                d.tree_open.remove(k.as_ref());
            }
        }
        self.reflatten();
        self.refresh_rows()
    }

    pub(crate) fn toggle_tree_row(&self, key: &str) {
        let open = {
            let mut d = self.0.borrow_mut();
            if !d.tree_flat.iter().any(|r| r.key == key && r.expandable) {
                return;
            }
            if !d.tree_open.remove(key) {
                d.tree_open.insert(key.to_string());
            }
            d.tree_open.contains(key)
        };
        self.reflatten();
        self.refresh_rows();
        let f = self.0.borrow().h.tree_toggle.clone();
        if let Some(f) = f {
            f(key, open);
        }
    }

    fn reflatten(&self) {
        let n = {
            let mut d = self.0.borrow_mut();
            let d = &mut *d;
            let mut flat = std::mem::take(&mut d.tree_flat);
            flat.clear();
            fn walk(items: &[TreeItem], depth: i64, open: &HashSet<String>, out: &mut Vec<FlatRow>) {
                for it in items {
                    let is_open = open.contains(&it.key) && !it.kids.is_empty();
                    out.push(FlatRow {
                        key: it.key.clone(),
                        cells: it.cells.clone(),
                        depth,
                        expandable: !it.kids.is_empty(),
                        expanded: is_open,
                    });
                    if is_open {
                        walk(&it.kids, depth + 1, open, out);
                    }
                }
            }
            walk(&d.tree_items, 0, &d.tree_open, &mut flat);
            d.tree_flat = flat;
            d.tree_flat.len()
        };
        self.set(wire::PROP_ROW_COUNT, i(n as i64));
    }

    fn tree_rows_window(&self, start: i32, end: i32) -> (Vec<Vec<String>>, Vec<Value>) {
        let start = start.max(0);
        let d = self.0.borrow();
        let mut rows = Vec::new();
        let mut meta = Vec::new();
        let mut i = start;
        while i <= end && (i as usize) < d.tree_flat.len() {
            let r = &d.tree_flat[i as usize];
            rows.push(r.cells.clone());
            let mut m = Map::new();
            m.insert("key".into(), Value::String(r.key.clone()));
            m.insert("d".into(), Value::from(r.depth));
            if r.expandable {
                m.insert("k".into(), Value::Bool(true));
                if r.expanded {
                    m.insert("x".into(), Value::Bool(true));
                }
            }
            meta.push(Value::Object(m));
            i += 1;
        }
        (rows, meta)
    }

    // ---- terminal grid ----------------------------------------------------------------------

    pub fn term_colors(&self, fg: impl Into<String>, bg: impl Into<String>) -> Node {
        let mut p = BTreeMap::new();
        p.insert(wire::PROP_FG.to_string(), s(fg));
        p.insert(wire::PROP_BG.to_string(), s(bg));
        self.set_many(p)
    }
    pub fn set_term_lines(&self, lines: impl IntoIterator<Item = (i32, Vec<TermRun>)>) -> Node {
        let p = lines
            .into_iter()
            .map(|(y, runs)| (format!("{}{}", wire::PROP_LINE_PREFIX, y), PV::Runs(runs)))
            .collect();
        self.set_many(p)
    }
    pub fn set_term_cursor(&self, c: TermCursor) -> Node {
        self.set(wire::PROP_CURSOR, PV::Cursor(c))
    }
}

/// The Go `nodeJSON` tree, snapshotted at queue time; props are read when it is encoded,
/// like Go sharing the props map with the queued op.
pub(crate) struct NodeSnap {
    id: i32,
    typ: Type,
    node: Node,
    kids: Vec<NodeSnap>,
}

impl NodeSnap {
    pub(crate) fn of(n: &Node) -> NodeSnap {
        let d = n.0.borrow();
        NodeSnap { id: d.id, typ: d.typ.clone(), node: n.clone(), kids: d.kids.iter().map(NodeSnap::of).collect() }
    }
}

impl Serialize for NodeSnap {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let d = self.node.0.borrow();
        let mut st = s.serialize_struct("node", 4)?;
        st.serialize_field("id", &self.id)?;
        st.serialize_field("type", self.typ.as_str())?;
        if !d.props.is_empty() {
            st.serialize_field("p", &d.props)?;
        }
        if !self.kids.is_empty() {
            st.serialize_field("kids", &self.kids)?;
        }
        st.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn increasing_run_basic() {
        assert_eq!(increasing_run(&[3, 1, 2, 5, 4]), vec![1, 2, 4]);
        assert_eq!(increasing_run(&[]), Vec::<usize>::new());
    }
}
