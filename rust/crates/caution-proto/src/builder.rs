//! Factory boundary for the complete Go inflater. Constructors establish the Go
//! defaults. Setters receive decoded values and are called only for present props.
use crate::{
    decode::{self as d, Property},
    inflate::{subscribed, Node, NodeStore, Props},
};
use serde_json::{json, Value};
use std::{collections::HashMap, time::Duration};
pub type Id = i64;
pub const WIDGET_TYPES: &[&str] = &[
    "panel",
    "label",
    "richtext",
    "button",
    "checkbox",
    "textfield",
    "textarea",
    "vstack",
    "hstack",
    "dock",
    "flow",
    "scroll",
    "grid",
    "split",
    "table",
    "tree",
    "select",
    "progress",
    "slider",
    "radio",
    "tabs",
    "dialog",
    "image",
    "shader",
    "glass",
    "veil",
    "termgrid",
];
#[derive(Clone, Debug, PartialEq)]
pub enum Delivery {
    Immediate,
    Debounce(Duration),
    LargePaste,
}
#[derive(Clone, Debug, PartialEq)]
pub struct UiEvent {
    pub id: Id,
    pub event: String,
    pub value: Value,
    pub delivery: Delivery,
}
/// Implementations keep widget handles internally keyed by wire ID. `command`
/// must force text value/clear despite focus and implement focus/reveal/tabout.
pub trait UiBuilder {
    fn construct(&mut self, id: Id, kind: &str);
    fn set_prop(&mut self, id: Id, name: &str, value: Property);
    fn property(&self, id: Id, name: &str) -> Option<Property>;
    fn bind(&mut self, id: Id, event: &str, enabled: bool);
    fn insert(&mut self, parent: Id, child: Id, index: usize);
    fn remove(&mut self, id: Id);
    fn reset(&mut self);
    fn set_root(&mut self, id: Id);
    fn focused(&self, id: Id) -> bool;
    fn dragging(&self, id: Id) -> bool;
    fn command(&mut self, id: Id, cmd: &str, value: &str) -> Option<Value>;
    /// Must copy incoming rows and metadata; reset discards previous cached rows.
    fn rows(&mut self, id: Id, start: i64, rows: &Value, meta: &Value, reset: bool);
    fn damage(&mut self, id: Id);
    fn structural(&mut self);
}
pub struct Inflater<B> {
    pub builder: B,
    pub store: NodeStore,
    bindings: HashMap<(Id, String), bool>,
}
impl<B: UiBuilder> Inflater<B> {
    pub fn new(builder: B) -> Self {
        Self {
            builder,
            store: NodeStore::default(),
            bindings: HashMap::new(),
        }
    }
    pub fn mount(&mut self, node: Node) {
        self.builder.reset();
        self.bindings.clear();
        self.store.mount(node.clone());
        self.build(&node);
        self.builder.set_root(node.id);
    }
    fn build(&mut self, node: &Node) {
        let kind = if WIDGET_TYPES.contains(&node.kind.as_str()) {
            node.kind.as_str()
        } else {
            "panel"
        };
        self.builder.construct(node.id, kind);
        self.apply(node.id, &node.p);
        for (i, kid) in node.kids.iter().enumerate() {
            self.build(kid);
            self.builder.insert(node.id, kid.id, i);
        }
    }
    fn put(&mut self, id: Id, name: &str, value: Property) {
        self.builder.set_prop(id, name, value);
    }
    fn scalars(&mut self, id: Id, p: &Props, spec: &[(&str, char, f32)]) {
        for &(key, kind, default) in spec {
            if let Some(value) = d::scalar(p, key, kind, default) {
                self.put(id, key, value)
            }
        }
    }
    fn bind(&mut self, id: Id, event: &str, enabled: bool) {
        self.bindings.insert((id, event.into()), enabled);
        self.builder.bind(id, event, enabled);
    }
    pub fn apply(&mut self, id: Id, p: &Props) {
        let Some(n) = self.store.by_id.get(&id) else {
            return;
        };
        let kind = if WIDGET_TYPES.contains(&n.kind.as_str()) {
            n.kind.clone()
        } else {
            "panel".into()
        };
        self.scalars(
            id,
            p,
            &[
                ("dock", 's', 0.),
                ("windowDrag", 'b', 0.),
                ("span", 'i', 1.),
                ("width", 'p', 0.),
                ("height", 'p', 0.),
                ("clips", 'b', 0.),
                ("noFade", 'b', 0.),
                ("tip", 's', 0.),
                ("mouseCursor", 's', 0.),
                ("sound", 's', 0.),
            ],
        );
        for key in [
            "frame",
            "anchors",
            "stack",
            "effect",
            "context",
            "popMenu",
            "selectionContext",
        ] {
            if let Some(v) = p.get(key) {
                let prop = match key {
                    "frame" => Property::Frame(d::frame(v)),
                    "anchors" => Property::Anchors(d::anchors(v)),
                    "stack" => Property::Stack(d::stack(v)),
                    "effect" => Property::Effect(d::effect(v)),
                    _ => Property::Context(d::context(v)),
                };
                self.put(id, key, prop);
            }
        }
        for key in ["fadeIn", "fadeOut", "slideIn", "slideOut"] {
            if let Some(n) = p.get(key).and_then(d::num) {
                self.put(id, key, Property::Integer(n as i64));
            }
        }
        for event in ["context", "pop-menu", "selection-context"] {
            if subscribed(p, event) {
                self.bind(id, event, true)
            }
        }
        if p.contains_key("on") {
            self.bind(id, "click", false);
        }
        if subscribed(p, "click") && !matches!(kind.as_str(), "scroll" | "split" | "veil") {
            self.bind(id, "click", true);
        }
        if matches!(
            kind.as_str(),
            "button" | "checkbox" | "textfield" | "textarea"
        ) {
            self.scalars(id, p, &[("disabled", 'b', 0.)]);
        }
        let spec: &[(&str, char, f32)] = match kind.as_str() {
            "panel" => &[("borderWidth", 'n', 1.)],
            "label" => &[
                ("text", 's', 0.),
                ("selectable", 'b', 0.),
                ("wrap", 'b', 0.),
            ],
            "richtext" => &[
                ("selectable", 'b', 0.),
                ("clickThrough", 'b', 0.),
                ("singleLine", 'b', 0.),
            ],
            "button" => &[
                ("label", 's', 0.),
                ("primary", 'b', 0.),
                ("default", 'b', 0.),
                ("radius", 'p', 0.),
                ("icon", 's', 0.),
            ],
            "checkbox" => &[("label", 's', 0.), ("checked", 'b', 0.)],
            "vstack" | "hstack" => &[
                ("padding", 'n', 0.),
                ("spacing", 'n', 8.),
                ("align", 's', 0.),
            ],
            "flow" => &[
                ("padding", 'n', 0.),
                ("spacing", 'n', 8.),
                ("rowGap", 'p', 0.),
                ("align", 's', 0.),
            ],
            "dock" => &[("padding", 'n', 0.), ("gap", 'n', 0.)],
            "scroll" => &[("insetBottom", 'n', 0.), ("stickBottom", 'b', 0.)],
            "table" | "tree" => &[
                ("rowCount", 'i', 0.),
                ("rowHeight", 'n', 0.),
                ("sortKey", 's', 0.),
                ("selected", 'i', -1.),
                ("rowKey", 'i', -1.),
                ("selectedKey", 's', 0.),
            ],
            "progress" => &[("value", 'n', 0.)],
            "slider" => &[("min", 'n', 0.), ("max", 'n', 1.), ("step", 'n', 0.)],
            "radio" | "select" => &[("selected", 'i', -1.)],
            "tabs" => &[("selected", 'i', 0.)],
            "dialog" => &[
                ("title", 's', 0.),
                ("cardWidth", 'n', 420.),
                ("cardHeight", 'n', 200.),
            ],
            "split" => &[
                ("pos", 'n', 300.),
                ("pinEnd", 'b', 0.),
                ("minA", 'n', 80.),
                ("minB", 'n', 80.),
            ],
            "image" => &[("src", 's', 0.), ("alt", 's', 0.)],
            "shader" => &[("frag", 's', 0.), ("animate", 'b', 0.)],
            "grid" => &[("colGap", 'n', 12.), ("rowGap", 'n', 10.)],
            "termgrid" => &[
                ("size", 'n', 14.),
                ("font", 's', 0.),
                ("pad", 'n', 0.),
                ("padding", 'n', 0.),
            ],
            _ => &[],
        };
        self.scalars(id, p, spec);
        if matches!(kind.as_str(), "label" | "richtext") {
            // Font fields ignore null or malformed values, unlike ordinary set().
            for key in ["size", "weight", "italic", "mono", "font"] {
                if kind == "richtext" && !matches!(key, "size" | "font") {
                    continue;
                }
                if let Some(v) = p.get(key) {
                    let prop = match key {
                        "size" => d::num(v).map(Property::Number),
                        "weight" => d::num(v).map(|n| Property::Integer(n as i64)),
                        "italic" | "mono" => v.as_bool().map(Property::Bool),
                        _ => v.as_str().map(|s| Property::Text(s.into())),
                    };
                    if let Some(prop) = prop {
                        self.put(id, key, prop)
                    }
                }
            }
        }
        let colors: &[&str] = match kind.as_str() {
            "panel" => &["bg", "borderColor"],
            "label" | "richtext" | "button" => &["color"],
            "glass" => &["hoverFill"],
            "termgrid" => &["fg", "bg"],
            _ => &[],
        };
        for key in colors {
            if let Some(v) = p.get(*key) {
                let mut color = d::color(v);
                if color.is_none() && matches!(kind.as_str(), "label" | "richtext") {
                    color = Some(d::Color::Token("ink".into()))
                }
                if kind != "termgrid" || color.is_some() {
                    self.put(id, key, Property::Color(color));
                }
            }
        }
        if matches!(kind.as_str(), "panel" | "image") {
            if let Some(v) = p.get("radius") {
                self.put(id, "radius", Property::Radius(d::radius(v)));
            }
        }
        if kind == "panel" {
            if let Some(v) = p.get("shadow") {
                self.put(id, "shadow", Property::Shadow(d::shadow(v)));
            }
        }
        if kind == "richtext" {
            if let Some(v) = p.get("spans") {
                self.put(id, "spans", Property::Spans(d::spans(v)));
            }
        }
        if matches!(kind.as_str(), "textfield" | "textarea") {
            self.apply_text(id, p);
            if kind == "textarea" {
                self.scalars(
                    id,
                    p,
                    &[
                        ("rows", 'i', 4.),
                        ("maxRows", 'i', 0.),
                        ("enterSends", 'b', 0.),
                    ],
                );
            }
        }
        if kind == "slider" && !self.builder.dragging(id) {
            self.scalars(id, p, &[("value", 'n', 0.)]);
        }
        if matches!(kind.as_str(), "select" | "radio" | "tabs") {
            if let Some(a) = p.get("options").and_then(Value::as_array) {
                self.put(
                    id,
                    "options",
                    Property::Options(a.iter().map(d::string).collect()),
                );
            }
        }
        if matches!(kind.as_str(), "table" | "tree" | "grid") {
            if let Some(v) = p.get("columns").filter(|v| v.is_array()) {
                self.put(
                    id,
                    "columns",
                    if kind == "grid" {
                        Property::Tracks(d::tracks(v))
                    } else {
                        Property::Columns(d::columns(v))
                    },
                );
            }
        }
        for (key, expected, fallback) in match kind.as_str() {
            "table" | "tree" => vec![("sortDir", "desc", "asc")],
            "split" => vec![("axis", "v", "h")],
            "image" => vec![("fit", "cover", "contain")],
            _ => vec![],
        } {
            if let Some(v) = p.get(key) {
                let s = v.as_str().unwrap_or("");
                let s = if s == expected || (kind == "image" && s == "fill") {
                    s
                } else {
                    fallback
                };
                self.put(id, key, Property::Text(s.into()));
            }
        }
        if kind == "shader" {
            if let Some(v) = p.get("uniforms") {
                let mut next = d::float_map(v);
                if let Some(Property::Floats(old)) = self.builder.property(id, "uniforms") {
                    for (k, v) in old {
                        next.entry(k).or_insert(v);
                    }
                }
                self.put(id, "uniforms", Property::Floats(next));
            }
        }
        if kind == "termgrid" {
            for (y, runs) in crate::termgrid::decode_lines(p) {
                self.put(
                    id,
                    &format!("line:{y}"),
                    Property::Json(serde_json::to_value(runs).expect("terminal rows serialize")),
                );
            }
            if let Some(v) = p.get("cursor").filter(|v| v.is_object()) {
                self.put(id, "cursor", Property::Json(decode_cursor(v)));
            }
        }
        let events: &[&str] = match kind.as_str() {
            "richtext" => &["span-click"],
            "checkbox" => &["toggle"],
            "table" | "tree" => &[
                "visible-range",
                "sort",
                "row-select",
                "row-activate",
                "toggle",
                "cell-activate",
                "col-resize",
            ],
            "slider" => &["input", "commit"],
            "radio" | "tabs" | "select" => &["select"],
            "dialog" | "veil" => &["dismiss"],
            "split" => &["split-resize"],
            "glass" => &["pick", "drag", "drop", "wheel", "rpick", "rdrag", "rdrop"],
            "termgrid" => &["term-input", "term-focus", "term-mouse", "grid-size"],
            _ => &[],
        };
        for ev in events {
            if subscribed(p, ev) {
                self.bind(id, ev, true);
            }
        }
        self.store.set(id, p);
    }
    fn apply_text(&mut self, id: Id, p: &Props) {
        self.scalars(
            id,
            p,
            &[
                ("radius", 'p', 0.),
                ("placeholder", 's', 0.),
                ("size", 'n', 14.),
                ("mono", 'b', 0.),
                ("font", 's', 0.),
                ("sensitive", 'b', 0.),
                ("navKeys", 'b', 0.),
                ("debounce", 'p', 0.),
            ],
        );
        if !self.builder.focused(id) {
            self.scalars(id, p, &[("value", 's', 0.)]);
        }
        for ev in [
            "input",
            "commit",
            "submit",
            "large-paste",
            "nav",
            "dismiss",
            "tab",
            "height",
        ] {
            if subscribed(p, ev) {
                let is_area = self.store.by_id[&id].kind == "textarea";
                if ev != "height" || is_area {
                    self.bind(id, ev, true);
                }
            }
        }
    }
    pub fn remove(&mut self, id: Id) {
        if let Some(n) = self.store.by_id.get(&id) {
            let kids = n.kids.clone();
            for kid in kids {
                self.remove(kid)
            }
            self.builder.remove(id);
            self.bindings.retain(|(node, _), _| *node != id);
            self.store.remove(id);
        }
    }
    /// Mount/patch messages or individual patch ops from Session::pump.
    pub fn dispatch(&mut self, msg: &Value) -> Vec<UiEvent> {
        if msg["t"] == "mount" {
            if let Ok(node) = serde_json::from_value(msg["root"].clone()) {
                self.mount(node);
                let focus = msg["focus"].as_i64().unwrap_or(0);
                if self.store.by_id.contains_key(&focus) {
                    self.builder.command(focus, "focus", "");
                }
            }
            return vec![];
        }
        if msg["t"] == "patch" {
            return msg["ops"]
                .as_array()
                .map(|ops| ops.iter().flat_map(|op| self.dispatch(op)).collect())
                .unwrap_or_default();
        }
        let id = msg["id"].as_i64().unwrap_or(0);
        let parent = msg["parent"].as_i64().unwrap_or(0);
        let index = msg["index"].as_i64().unwrap_or(0);
        match msg["op"].as_str().unwrap_or("") {
            "set" => {
                if let Some(p) = msg["p"].as_object() {
                    if self.store.by_id.contains_key(&id) {
                        self.apply(id, p);
                        self.builder.damage(id);
                    }
                }
            }
            "insert" => {
                if self.store.by_id.contains_key(&parent) {
                    if let Ok(node) = serde_json::from_value::<Node>(msg["node"].clone()) {
                        let i = (index.max(0) as usize).min(self.store.by_id[&parent].kids.len());
                        self.store.insert(parent, index, node.clone());
                        self.build(&node);
                        self.builder.structural();
                        self.builder.insert(parent, node.id, i);
                    }
                }
            }
            "remove" => {
                self.builder.structural();
                self.remove(id);
            }
            "move" => {
                let before = self.store.by_id.get(&id).map(|n| n.parent);
                self.store.move_node(id, parent, index);
                if self
                    .store
                    .by_id
                    .get(&id)
                    .is_some_and(|n| n.parent == Some(parent))
                    && before.is_some()
                {
                    let i = self.store.by_id[&parent]
                        .kids
                        .iter()
                        .position(|kid| *kid == id)
                        .unwrap();
                    self.builder.structural();
                    self.builder.insert(parent, id, i);
                }
            }
            "rows" => {
                if self
                    .store
                    .by_id
                    .get(&id)
                    .is_some_and(|n| matches!(n.kind.as_str(), "table" | "tree"))
                {
                    self.builder.rows(
                        id,
                        msg["start"].as_i64().unwrap_or(0),
                        &msg["rows"],
                        &msg["meta"],
                        msg["reset"].as_bool().unwrap_or(false),
                    );
                }
            }
            "cmd" => {
                if self.store.by_id.contains_key(&id) {
                    let cmd = msg["cmd"].as_str().unwrap_or("");
                    if let Some(value) =
                        self.builder
                            .command(id, cmd, msg["value"].as_str().unwrap_or(""))
                    {
                        if cmd == "bounds" {
                            return vec![UiEvent {
                                id,
                                event: "bounds".into(),
                                value,
                                delivery: Delivery::Immediate,
                            }];
                        }
                    }
                }
            }
            _ => {}
        }
        vec![]
    }
    /// Callback arguments use the Go callback order; this creates the exact wire payload.
    pub fn event(&self, id: Id, event: &str, args: &[Value]) -> Option<UiEvent> {
        if !self
            .bindings
            .get(&(id, event.into()))
            .copied()
            .unwrap_or(false)
        {
            return None;
        }
        let n = self.store.by_id.get(&id)?;
        let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Null);
        let value = match event {
            "click" | "dismiss" => Value::Null,
            "selection-context" => json!({"id":arg(0),"start":arg(1),"end":arg(2)}),
            "tab" => json!({"shift":arg(0),"value":arg(1),"caret":arg(2)}),
            "visible-range" => json!({"start":arg(0),"end":arg(1)}),
            "sort" => json!({"key":arg(0),"asc":arg(1)}),
            "row-select" | "row-activate" => {
                if arg(1).as_str().unwrap_or("").is_empty() {
                    arg(0)
                } else {
                    json!({"row":arg(0),"key":arg(1)})
                }
            }
            "toggle" if matches!(n.kind.as_str(), "table" | "tree") => {
                json!({"row":arg(0),"key":arg(1)})
            }
            "cell-activate" => json!({"row":arg(0),"key":arg(1),"col":arg(2),"value":arg(3)}),
            "col-resize" => json!({"key":arg(0),"width":arg(1)}),
            "pick" => json!({"x":arg(0),"y":arg(1),"target":arg(2)}),
            "drag" | "drop" | "rpick" | "rdrag" | "rdrop" => json!({"x":arg(0),"y":arg(1)}),
            "wheel" => json!({"x":arg(0),"y":arg(1),"dx":arg(2),"dy":arg(3)}),
            "grid-size" => json!({"cols":arg(0),"rows":arg(1)}),
            _ => arg(0),
        };
        let delivery = if event == "large-paste" {
            Delivery::LargePaste
        } else if event == "input" {
            let ms = if n.kind == "slider" {
                100.
            } else {
                match self.builder.property(id, "debounce") {
                    Some(Property::OptionalNumber(Some(n))) => n,
                    _ => 150.,
                }
            };
            if ms > 0. {
                Delivery::Debounce(Duration::from_secs_f64(ms as f64 / 1000.))
            } else {
                Delivery::Immediate
            }
        } else {
            Delivery::Immediate
        };
        Some(UiEvent {
            id,
            event: event.into(),
            value,
            delivery,
        })
    }
}
fn decode_cursor(v: &Value) -> Value {
    json!({"x":d::number(&v["x"]) as i32,"y":d::number(&v["y"]) as i32,"w":d::number(&v["w"]) as i32,"v":d::boolean(&v["v"]),"blink":d::boolean(&v["blink"]),"shape":d::string(&v["shape"]),"ch":d::string(&v["ch"]),"f":v["f"],"b":v["b"]})
}
