//! Ported protocol assertions from Go inflate/move/richtext/tab/selection tests.
//! Rendering/hit-testing assertions belong to the real UI adapter suite.
use crate::{
    builder::*,
    decode::*,
    inflate::{Node, Props},
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
#[derive(Default)]
struct Fake {
    kinds: HashMap<Id, String>,
    props: HashMap<(Id, String), Property>,
    parents: HashMap<Id, Id>,
    kids: HashMap<Id, Vec<Id>>,
    focus: Option<Id>,
    drag: HashSet<Id>,
    constructs: usize,
    root: Option<Id>,
    commands: Vec<(Id, String, String)>,
    damaged: Vec<Id>,
    structural: usize,
    events: HashSet<(Id, String)>,
}
impl Fake {
    fn get(&self, id: Id, key: &str) -> Property {
        self.property(id, key)
            .unwrap_or_else(|| panic!("missing {id}/{key}"))
    }
}
impl UiBuilder for Fake {
    fn construct(&mut self, id: Id, kind: &str) {
        self.kinds.insert(id, kind.into());
        self.constructs += 1;
        self.kids.insert(id, vec![]);
        if matches!(kind, "label" | "richtext") {
            self.set_prop(id, "size", Property::Number(13.));
        }
        if matches!(kind, "textfield" | "textarea") {
            self.set_prop(id, "value", Property::Text(String::new()));
        }
        if kind == "tree" {
            self.set_prop(id, "tree", Property::Bool(true));
        }
    }
    fn set_prop(&mut self, id: Id, key: &str, value: Property) {
        self.props.insert((id, key.into()), value);
    }
    fn property(&self, id: Id, key: &str) -> Option<Property> {
        self.props.get(&(id, key.into())).cloned()
    }
    fn bind(&mut self, id: Id, event: &str, enabled: bool) {
        if enabled {
            self.events.insert((id, event.into()));
        } else {
            self.events.remove(&(id, event.into()));
        }
    }
    fn insert(&mut self, parent: Id, child: Id, index: usize) {
        if let Some(old) = self.parents.insert(child, parent) {
            self.kids.get_mut(&old).unwrap().retain(|id| *id != child);
        }
        let kids = self.kids.get_mut(&parent).unwrap();
        kids.insert(index.min(kids.len()), child);
    }
    fn remove(&mut self, id: Id) {
        self.kinds.remove(&id);
        self.props.retain(|(node, _), _| *node != id);
        if let Some(p) = self.parents.remove(&id) {
            self.kids.get_mut(&p).unwrap().retain(|n| *n != id);
        }
        self.kids.remove(&id);
    }
    fn reset(&mut self) {
        *self = Self::default();
    }
    fn set_root(&mut self, id: Id) {
        self.root = Some(id);
    }
    fn focused(&self, id: Id) -> bool {
        self.focus == Some(id)
    }
    fn dragging(&self, id: Id) -> bool {
        self.drag.contains(&id)
    }
    fn command(&mut self, id: Id, cmd: &str, value: &str) -> Option<Value> {
        self.commands.push((id, cmd.into(), value.into()));
        match cmd {
            "focus" => self.focus = Some(id),
            "value" => self.set_prop(id, "value", Property::Text(value.into())),
            "clear" => self.set_prop(id, "value", Property::Text(String::new())),
            "bounds" => return Some(json!({"x":1,"y":2,"w":3,"h":4})),
            _ => {}
        }
        None
    }
    fn rows(&mut self, id: Id, start: i64, rows: &Value, meta: &Value, reset: bool) {
        self.set_prop(
            id,
            "rows",
            Property::Json(json!({"start":start,"rows":rows,"meta":meta,"reset":reset})),
        );
    }
    fn damage(&mut self, id: Id) {
        self.damaged.push(id);
    }
    fn structural(&mut self) {
        self.structural += 1;
    }
}
fn props(v: Value) -> Props {
    v.as_object().unwrap().clone()
}
fn node(id: i64, kind: &str, p: Value) -> Node {
    Node {
        id,
        kind: kind.into(),
        p: props(p),
        kids: vec![],
    }
}
fn fixture(kind: &str, p: Value) -> Inflater<Fake> {
    let mut i = Inflater::new(Fake::default());
    i.mount(node(1, kind, p));
    i
}
#[test]
fn field_echo_and_commands() {
    for kind in ["textfield", "textarea"] {
        let mut i = fixture(kind, json!({"value":"draft"}));
        i.builder.focus = Some(1);
        i.dispatch(&json!({"op":"set","id":1,"p":{"value":"server"}}));
        assert_eq!(i.builder.get(1, "value"), Property::Text("draft".into()));
        i.dispatch(&json!({"op":"cmd","id":1,"cmd":"value","value":"$1,000"}));
        assert_eq!(i.builder.get(1, "value"), Property::Text("$1,000".into()));
        i.dispatch(&json!({"op":"cmd","id":1,"cmd":"clear"}));
        assert_eq!(i.builder.get(1, "value"), Property::Text("".into()));
    }
}
#[test]
fn mount_focus() {
    let mut i = Inflater::new(Fake::default());
    i.dispatch(&json!({"t":"mount","focus":2,"root":{"id":1,"type":"panel","kids":[{"id":2,"type":"textfield"}]}}));
    assert_eq!(i.builder.focus, Some(2));
    assert_eq!(i.builder.root, Some(1));
}
#[test]
fn remove_subtree() {
    let mut i = Inflater::new(Fake::default());
    i.dispatch(&json!({"t":"mount","root":{"id":1,"type":"panel","kids":[{"id":2,"type":"panel","kids":[{"id":3,"type":"panel"}]},{"id":4,"type":"glass"}]}}));
    i.remove(2);
    assert_eq!(i.builder.kids[&1], vec![4]);
    for id in [2, 3] {
        assert!(!i.builder.kinds.contains_key(&id));
        assert!(!i.store.by_id.contains_key(&id));
    }
}
#[test]
fn set_reset() {
    let mut i = fixture("split", json!({"pos":120,"pinEnd":true}));
    i.apply(1, &props(json!({"minA":40})));
    assert_eq!(i.builder.get(1, "pos"), Property::Number(120.));
    assert_eq!(i.builder.get(1, "pinEnd"), Property::Bool(true));
    i.apply(1, &props(json!({"pos":null,"pinEnd":null,"width":200})));
    assert_eq!(i.builder.get(1, "pos"), Property::Number(300.));
    assert_eq!(i.builder.get(1, "pinEnd"), Property::Bool(false));
    assert_eq!(
        i.builder.get(1, "width"),
        Property::OptionalNumber(Some(200.))
    );
    i.apply(1, &props(json!({"width":null})));
    assert_eq!(i.builder.get(1, "width"), Property::OptionalNumber(None));
}
#[test]
fn shader_uniform_merge_damage() {
    let mut i = fixture("shader", json!({"frag":"f","uniforms":{"a":1,"b":2}}));
    i.dispatch(&json!({"op":"set","id":1,"p":{"uniforms":{"a":3,"bad":false}}}));
    assert_eq!(
        i.builder.get(1, "uniforms"),
        Property::Floats([("a".into(), 3.), ("b".into(), 2.)].into())
    );
    assert_eq!(i.builder.damaged, vec![1]);
}
#[test]
fn click_unsubscribe() {
    let mut i = fixture("panel", json!({"on":["click"]}));
    assert_eq!(i.event(1, "click", &[]).unwrap().value, Value::Null);
    i.apply(1, &props(json!({"text":"keep callback"})));
    assert!(i.event(1, "click", &[]).is_some());
    i.apply(1, &props(json!({"on":[]})));
    assert!(i.event(1, "click", &[]).is_none());
    for kind in ["scroll", "split", "veil"] {
        assert!(fixture(kind, json!({"on":["click"]}))
            .event(1, "click", &[])
            .is_none());
    }
}
#[test]
fn disabled_setter() {
    let mut i = fixture("button", json!({"disabled":true}));
    assert_eq!(i.builder.get(1, "disabled"), Property::Bool(true));
    i.apply(1, &props(json!({"disabled":false})));
    assert_eq!(i.builder.get(1, "disabled"), Property::Bool(false));
}
#[test]
fn move_preserves_runtime_state_and_identity() {
    let mut i = Inflater::new(Fake::default());
    i.dispatch(&json!({"t":"mount","root":{"id":1,"type":"vstack","kids":[{"id":2,"type":"scroll","kids":[{"id":3,"type":"panel"}]},{"id":4,"type":"textfield"},{"id":5,"type":"vstack"}]}}));
    i.builder.set_prop(2, "scrollY", Property::Number(300.));
    i.builder
        .set_prop(4, "value", Property::Text("typed".into()));
    let count = i.builder.constructs;
    i.dispatch(&json!({"op":"move","id":2,"parent":5,"index":0}));
    i.dispatch(&json!({"op":"move","id":4,"parent":1,"index":0}));
    assert_eq!(i.builder.constructs, count);
    assert_eq!(i.builder.parents[&2], 5);
    assert_eq!(i.builder.kids[&1][0], 4);
    assert_eq!(i.builder.get(2, "scrollY"), Property::Number(300.));
    assert_eq!(i.builder.get(4, "value"), Property::Text("typed".into()));
    i.dispatch(&json!({"op":"move","id":5,"parent":3}));
    assert_eq!(i.builder.parents[&5], 1);
}
#[test]
fn richtext_spans_replace_and_event() {
    let mut i = fixture(
        "richtext",
        json!({"font":"Body","spans":[{"text":"see "},{"text":"here","bold":true,"action":"open","font":"Code"}],"on":["span-click"]}),
    );
    let Property::Spans(spans) = i.builder.get(1, "spans") else {
        panic!()
    };
    assert_eq!(
        spans.iter().map(|s| s.text.as_str()).collect::<String>(),
        "see here"
    );
    assert_eq!(spans[1].font, "Code");
    assert_eq!(i.builder.get(1, "font"), Property::Text("Body".into()));
    i.apply(1, &props(json!({"spans":[{"text":"gone"}]})));
    let Property::Spans(spans) = i.builder.get(1, "spans") else {
        panic!()
    };
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].text, "gone");
    assert_eq!(
        i.event(1, "span-click", &[json!("open")]).unwrap().value,
        "open"
    );
}
#[test]
fn selection_pick() {
    let i = fixture(
        "richtext",
        json!({"selectionContext":[{"id":1,"title":"Copy"}],"on":["selection-context"]}),
    );
    let Property::Context(items) = i.builder.get(1, "selectionContext") else {
        panic!()
    };
    assert_eq!(items[0].title, "Copy");
    assert_eq!(
        i.event(1, "selection-context", &[json!(1), json!(4), json!(8)])
            .unwrap()
            .value,
        json!({"id":1,"start":4,"end":8})
    );
}
#[test]
fn tab_payload_and_tabout_command() {
    let mut i = fixture("textfield", json!({"on":["tab"]}));
    assert_eq!(
        i.event(1, "tab", &[json!(true), json!("draft"), json!(3)])
            .unwrap()
            .value,
        json!({"shift":true,"value":"draft","caret":3})
    );
    for dir in ["1", "-1"] {
        i.dispatch(&json!({"op":"cmd","id":1,"cmd":"tabout","value":dir}));
        assert_eq!(
            i.builder.commands.last().unwrap(),
            &(1, "tabout".into(), dir.into())
        );
    }
}
#[test]
fn debounce_zero_default_slider_and_dynamic() {
    let mut i = fixture("textfield", json!({"on":["input"]}));
    assert_eq!(
        i.event(1, "input", &[json!("a")]).unwrap().delivery,
        Delivery::Debounce(std::time::Duration::from_millis(150))
    );
    i.apply(1, &props(json!({"debounce":0})));
    assert_eq!(
        i.event(1, "input", &[json!("a")]).unwrap().delivery,
        Delivery::Immediate
    );
    i.apply(1, &props(json!({"debounce":40})));
    assert_eq!(
        i.event(1, "input", &[]).unwrap().delivery,
        Delivery::Debounce(std::time::Duration::from_millis(40))
    );
    assert_eq!(
        fixture("slider", json!({"on":["input"]}))
            .event(1, "input", &[json!(0.5)])
            .unwrap()
            .delivery,
        Delivery::Debounce(std::time::Duration::from_millis(100))
    );
}
#[test]
fn slider_drag_suppresses_echo() {
    let mut i = fixture("slider", json!({"value":0.3}));
    i.builder.drag.insert(1);
    i.apply(1, &props(json!({"value":0.8})));
    assert_eq!(i.builder.get(1, "value"), Property::Number(0.3));
}
#[test]
fn constructors_and_unknown_fallback() {
    for kind in WIDGET_TYPES {
        assert_eq!(fixture(kind, json!({})).builder.kinds[&1], *kind);
    }
    assert_eq!(
        fixture("future-widget", json!({"borderWidth":null}))
            .builder
            .kinds[&1],
        "panel"
    );
}
#[test]
fn decoder_shapes() {
    assert_eq!(frame(&json!([1, 2, 3, 4])), Some([1., 2., 3., 4.]));
    assert_eq!(frame(&json!([1, 2, false, 4])), None);
    assert_eq!(
        anchors(&json!({"left":0,"top":"bad"})).unwrap().left,
        Some(0.)
    );
    assert_eq!(radius(&json!({"tl":2,"br":4})), [2., 0., 4., 0.]);
    assert_eq!(stack(&json!({"kind":"fill"})), StackSize::Fill(1.));
    assert_eq!(stack(&json!({"kind":"fixed"})), StackSize::Content);
    assert!(effect(&json!({"frag":""})).is_none());
    assert_eq!(shadow(&json!({})).unwrap().blur, 10.);
}
#[test]
fn table_events_and_rows() {
    let mut i = fixture(
        "tree",
        json!({"on":["row-select","cell-activate","toggle","col-resize"],"sortDir":"invalid","columns":[{"key":"name","weight":2}]}),
    );
    assert_eq!(i.builder.get(1, "sortDir"), Property::Text("asc".into()));
    assert_eq!(
        i.event(1, "row-select", &[json!(2), json!("")])
            .unwrap()
            .value,
        json!(2)
    );
    assert_eq!(
        i.event(1, "row-select", &[json!(2), json!("x")])
            .unwrap()
            .value,
        json!({"row":2,"key":"x"})
    );
    assert_eq!(
        i.event(
            1,
            "cell-activate",
            &[json!(2), json!("x"), json!("c"), json!("v")]
        )
        .unwrap()
        .value,
        json!({"row":2,"key":"x","col":"c","value":"v"})
    );
    i.dispatch(&json!({"op":"rows","id":1,"start":4,"reset":true,"rows":[["hello"]],"meta":[{"key":"x","d":2,"k":true,"x":false}]}));
    assert!(matches!(i.builder.get(1, "rows"), Property::Json(_)));
}
#[test]
fn bounds_reply() {
    let mut i = fixture("panel", json!({}));
    let reply = i.dispatch(&json!({"op":"cmd","id":1,"cmd":"bounds"}));
    assert_eq!(reply[0].event, "bounds");
    assert_eq!(reply[0].value, json!({"x":1,"y":2,"w":3,"h":4}));
}
