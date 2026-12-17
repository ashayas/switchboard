//! Ports of ops_test.go, node_move_test.go and selection_test.go.

use crate::session::{Init, Shared};
use crate::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

fn live(root: Node) -> Session {
    Session::headless(root)
}

fn ev(s: &Session, id: i32, ev: &str, value: serde_json::Value, seq: i64) {
    let m = serde_json::json!({"t": "ev", "id": id, "ev": ev, "value": value, "seq": seq});
    s.inject(&m.to_string());
}

#[test]
fn set_op() {
    let lbl = label("a");
    let s = live(panel().kids([&lbl]));
    lbl.set_text("b");
    assert_eq!(s.ops_json(), r#"[{"id":2,"op":"set","p":{"text":"b"}}]"#);
}

#[test]
fn add_insert() {
    let s = live(panel());
    let child = vstack().kids([label("x")]);
    s.root().unwrap().add(&child);
    assert_eq!((child.id(), child.children()[0].id()), (2, 3));
    assert_eq!(s.node_by_id(2), Some(child.clone()));
    assert_eq!(s.node_by_id(3).as_ref(), Some(&child.children()[0]));
    assert_eq!(child.0.borrow().born, 1);
    assert_eq!(
        s.ops_json(),
        r#"[{"index":0,"node":{"id":2,"type":"vstack","kids":[{"id":3,"type":"label","p":{"text":"x"}}]},"op":"insert","parent":1}]"#
    );
}

#[test]
fn remove_op() {
    let lbl = label("a");
    let s = live(panel().kids([&lbl]));
    lbl.remove();
    assert!(s.node_by_id(2).is_none());
    assert!(s.root().unwrap().children().is_empty());
    assert_eq!(s.ops_json(), r#"[{"id":2,"op":"remove"}]"#);
}

#[test]
fn insert_then_set() {
    let s = live(panel());
    let lbl = label("old");
    s.root().unwrap().add(&lbl);
    lbl.set_text("new");
    assert_eq!(
        s.ops_json(),
        r#"[{"index":0,"node":{"id":2,"type":"label","p":{"text":"new"}},"op":"insert","parent":1},{"id":2,"op":"set","p":{"text":"new"}}]"#
    );
}

#[test]
fn clear_op() {
    let s = live(panel().kids([label("a"), label("b")]));
    s.root().unwrap().clear();
    assert_eq!(s.ops_json(), r#"[{"id":2,"op":"remove"},{"id":3,"op":"remove"}]"#);
    assert_eq!(s.node_count(), 1);
}

#[test]
fn set_value_now() {
    let f = text_field("a");
    let s = live(panel().kids([&f]));
    f.set_value_now("$1,000");
    assert_eq!(s.ops_json(), r#"[{"cmd":"value","id":2,"op":"cmd","value":"$1,000"}]"#);
    assert_eq!(f.prop("value"), "$1,000");
}

#[test]
fn theme_timing() {
    let (tx, _rx) = std::sync::mpsc::channel();
    let pre = Session::new(Shared::new(tx), Init::default());
    pre.set_theme([("accent", "#ff0000")]);
    assert_eq!(pre.ops_json(), "[]");
    assert!(pre.0.st.borrow().theme.is_some());
    let s = live(panel());
    s.set_theme([("accent", "#ff0000")]);
    assert_eq!(s.ops_json(), r##"[{"op":"theme","tokens":{"accent":"#ff0000"}}]"##);
}

#[test]
fn tree_flatten() {
    let item = |k: &str, kids: Vec<TreeItem>| TreeItem { key: k.into(), cells: vec![k.into()], kids };
    let items = vec![
        item("a", vec![item("a1", vec![]), item("a2", vec![item("a2x", vec![])])]),
        item("b", vec![]),
    ];
    let t = tree([Col::new("n", "N")], items);
    let s = live(panel().kids([&t]));
    assert_eq!(t.prop_i64("rowCount"), Some(2));
    {
        let mut d = t.0.borrow_mut();
        d.last_start = 0;
        d.last_end = 9;
        d.has_range = true;
    }
    s.take_ops_json();
    t.expand(["a"]);
    assert_eq!(t.prop_i64("rowCount"), Some(4));
    assert_eq!(
        s.ops_json(),
        concat!(
            r#"[{"id":2,"op":"set","p":{"rowCount":4}},"#,
            r#"{"id":2,"meta":[{"d":0,"k":true,"key":"a","x":true},{"d":1,"key":"a1"},"#,
            r#"{"d":1,"k":true,"key":"a2"},{"d":0,"key":"b"}],"op":"rows","#,
            r#""reset":true,"rows":[["a"],["a1"],["a2"],["b"]],"start":0}]"#
        )
    );
    let toggled = Rc::new(RefCell::new(String::new()));
    let tg = toggled.clone();
    t.on_row_toggle(move |key, expanded| {
        assert!(!expanded, "toggle of open {key:?} reported expanded=true");
        *tg.borrow_mut() = key.into();
    });
    t.toggle_tree_row("a");
    assert_eq!(t.prop_i64("rowCount"), Some(2));
    assert_eq!(*toggled.borrow(), "a");
}

#[test]
fn uniform_merge() {
    let pane = shader(FX::new("vec4 effect(vec2 uv){return vec4(0.0);}").uniforms([("u_a", 1.0), ("u_b", 2.0)]));
    let s = live(panel().kids([&pane]));
    pane.set_uniform("u_a", 3.0);
    assert_eq!(s.ops_json(), r#"[{"id":2,"op":"set","p":{"uniforms":{"u_a":3}}}]"#);
    let u = pane.prop("uniforms");
    assert_eq!((u["u_a"].as_f64(), u["u_b"].as_f64()), (Some(3.0), Some(2.0)));
}

#[test]
fn preload_dedup() {
    let s = live(panel());
    s.preload(["/a.png", "/b.png"]);
    s.preload(["/a.png"]);
    assert_eq!(s.ops_json(), r#"[{"images":["/a.png","/b.png"],"op":"resource"}]"#);
}

#[test]
fn event_flood() {
    let fired = Rc::new(Cell::new(0));
    let f = fired.clone();
    let btn = button("x").on_click(move || f.set(f.get() + 1));
    let s = live(panel().kids([&btn]));
    for _ in 0..400 {
        ev(&s, btn.id(), "click", serde_json::Value::Null, 1);
    }
    assert!((200..=300).contains(&fired.get()), "flood delivered {}", fired.get());
}

#[test]
fn motion_flood() {
    let keys = Rc::new(Cell::new(0));
    let k = keys.clone();
    let g = term_grid().on_term_input(move |_| k.set(k.get() + 1)).on_term_mouse(|_| {});
    let s = live(panel().kids([&g]));
    for i in 0..1000 {
        ev(&s, g.id(), "term-mouse", serde_json::json!({"kind": "motion", "x": (i % 200) as f64}), 1);
    }
    for _ in 0..10 {
        ev(&s, g.id(), "term-input", serde_json::json!({"t": "a"}), 1);
    }
    assert_eq!(keys.get(), 10);
}

#[test]
fn focus_cmd() {
    let b = button("x");
    let s = live(panel().kids([&b]));
    b.reveal();
    b.focus();
    s.queue_pending_focus_for_test();
    assert_eq!(s.ops_json(), r#"[{"cmd":"reveal","id":2,"op":"cmd"},{"cmd":"focus","id":2,"op":"cmd"}]"#);
    assert!(!b.prop_keys().contains(&"focusSeq".to_string()));
}

#[test]
fn focus_order() {
    let root = panel();
    let s = live(root.clone());
    let f = text_field("");
    f.focus();
    root.add(&f);
    s.queue_pending_focus_for_test();
    let got = s.ops_json();
    assert!(got.starts_with(r#"[{"index":0,"node":"#) && got.ends_with(r#"{"cmd":"focus","id":2,"op":"cmd"}]"#), "{got}");
}

// ---- node_move_test.go --------------------------------------------------------------------

#[test]
fn reparent() {
    let (a, b, c) = (panel(), panel(), panel());
    a.add(&c);
    b.add(&c);
    a.clear();
    assert!(a.children().is_empty());
    assert_eq!(b.children().len(), 1);
    assert_eq!(c.parent(), Some(b));
}

#[test]
fn re_add_move() {
    let (a, b, c) = (label("a"), label("b"), label("c"));
    let s = live(panel().kids([&a, &b, &c]));
    s.root().unwrap().add(&a);
    assert_eq!(s.ops_json(), r#"[{"id":2,"index":2,"op":"move","parent":1}]"#);
    assert_eq!(s.root().unwrap().children(), vec![b, c, a.clone()]);
    assert_eq!(s.node_by_id(2), Some(a));
}

#[test]
fn move_keeps_birth() {
    let x = label("x");
    let p1 = panel().kids([&x]);
    let p2 = panel();
    let s = live(panel().kids([&p1, &p2]));
    let born = x.0.borrow().born;
    s.0.st.borrow_mut().seq += 5;
    p2.add(&x);
    assert_eq!(s.ops_json(), r#"[{"id":3,"index":0,"op":"move","parent":4}]"#);
    assert_eq!(x.parent(), Some(p2));
    assert!(p1.children().is_empty());
    assert_eq!(x.0.borrow().born, born);
}

#[test]
fn insert_index() {
    let (a, c) = (label("a"), label("c"));
    let s = live(panel().kids([&a, &c]));
    let b = label("b");
    s.root().unwrap().insert(1, &b);
    assert_eq!(s.ops_json(), r#"[{"index":1,"node":{"id":4,"type":"label","p":{"text":"b"}},"op":"insert","parent":1}]"#);
    assert_eq!(s.root().unwrap().children(), vec![a, b, c]);
}

#[test]
fn insert_move() {
    let (a, b, c) = (label("a"), label("b"), label("c"));
    let s = live(panel().kids([&a, &b, &c]));
    s.root().unwrap().insert(0, &c);
    assert_eq!(s.ops_json(), r#"[{"id":4,"index":0,"op":"move","parent":1}]"#);
    assert_eq!(s.root().unwrap().children(), vec![c, a, b]);
}

#[test]
fn insert_clamp() {
    let a = label("a");
    let s = live(panel().kids([&a]));
    let (b, c) = (label("b"), label("c"));
    s.root().unwrap().insert(9, &b);
    s.root().unwrap().insert(0, &c); // Go passes -1; usize clamps at 0
    assert_eq!(s.root().unwrap().children(), vec![c, a, b]);
    assert_eq!(
        s.ops_json(),
        concat!(
            r#"[{"index":1,"node":{"id":3,"type":"label","p":{"text":"b"}},"op":"insert","parent":1},"#,
            r#"{"index":0,"node":{"id":4,"type":"label","p":{"text":"c"}},"op":"insert","parent":1}]"#
        )
    );
}

#[test]
fn move_after_insert() {
    let s = live(panel());
    let (bx, x) = (panel(), label("x"));
    s.root().unwrap().add(&bx);
    s.root().unwrap().add(&x);
    bx.add(&x);
    assert_eq!(
        s.ops_json(),
        concat!(
            r#"[{"index":0,"node":{"id":2,"type":"panel"},"op":"insert","parent":1},"#,
            r#"{"index":1,"node":{"id":3,"type":"label","p":{"text":"x"}},"op":"insert","parent":1},"#,
            r#"{"id":3,"index":0,"op":"move","parent":2}]"#
        )
    );
}

#[test]
#[should_panic(expected = "cannot add a node under itself")]
fn cycle_panics() {
    let inner = panel();
    let outer = panel().kids([&inner]);
    let _s = live(panel().kids([&outer]));
    inner.add(&outer);
}

#[test]
fn cross_session() {
    let x = label("x");
    let _a = live(panel().kids([&x]));
    let s = live(panel());
    s.root().unwrap().add(&x);
    let got = s.ops_json();
    assert!(got.contains(r#""op":"insert""#) && !got.contains(r#""op":"move""#), "{got}");
}

#[test]
fn set_kids() {
    for (from, to, ops) in [
        ("abc", "abc", 0),
        ("abc", "bca", 1),
        ("abcde", "aecdb", 2),
        ("abcd", "dcba", 3),
        ("abc", "xbyc", 3),
        ("abc", "", 3),
        ("", "ab", 2),
        ("abcdef", "fbxda", 5),
    ] {
        let mut nodes = std::collections::HashMap::new();
        let mut get = |c: char| nodes.entry(c).or_insert_with(|| label(c.to_string())).clone();
        let f: Vec<Node> = from.chars().map(&mut get).collect();
        let t: Vec<Node> = to.chars().map(&mut get).collect();
        let s = live(panel().kids(f));
        s.root().unwrap().set_kids(t);
        let got: String = s.root().unwrap().children().iter().map(|k| k.prop_str("text").unwrap()).collect();
        let n = s.0.ops.borrow().len();
        assert_eq!((got.as_str(), n), (to, ops), "{from} to {to}");
    }
}

// ---- selection_test.go --------------------------------------------------------------------

#[test]
fn selection_pick() {
    let got = Rc::new(Cell::new((0, 0)));
    let g = got.clone();
    let rt = rich_text([Span::new("see here")])
        .selectable()
        .selection_context([SelectionItem::new("Copy", move |s, e| g.set((s, e)))]);
    let s = live(panel().kids([&rt]));
    ev(&s, rt.id(), "selection-context", serde_json::json!({"id": 1.0, "start": 4.0, "end": 8.0}), 1);
    assert_eq!(got.get(), (4, 8));
}

// ---- extra coverage -----------------------------------------------------------------------

#[test]
fn set_same_skips_scalars_only() {
    let l = label("a").w(10.0);
    let s = live(panel().kids([&l]));
    l.set_text("a").w(10.0).weight(600).weight(600);
    l.set_spans([Span::new("x")]).set_spans([Span::new("x")]);
    assert_eq!(
        s.ops_json(),
        r#"[{"id":2,"op":"set","p":{"weight":600}},{"id":2,"op":"set","p":{"spans":[{"text":"x"}]}},{"id":2,"op":"set","p":{"spans":[{"text":"x"}]}}]"#
    );
    // client-owned props always resend
    let c = checkbox("c", true);
    let s = live(panel().kids([&c]));
    c.set_checked(true);
    assert_eq!(s.ops_json(), r#"[{"id":2,"op":"set","p":{"checked":true}}]"#);
}

#[test]
fn pinned_and_updates_run_fifo() {
    let s = live(panel());
    let log = Rc::new(RefCell::new(Vec::new()));
    let pin = s.pin(log.clone());
    let l2 = log.clone();
    s.update(move || l2.borrow_mut().push("local"));
    let p2 = pin.clone();
    std::thread::spawn(move || p2.update(|l| l.borrow_mut().push("remote"))).join().unwrap();
    s.run_pending();
    assert_eq!(*log.borrow(), vec!["local", "remote"]);
}

#[test]
fn panic_in_handler_shows_crash_dialog() {
    let b = button("boom").on_click(|| panic!("kaboom"));
    let s = live(panel().kids([&b]));
    ev(&s, b.id(), "click", serde_json::Value::Null, 1);
    let ops = s.ops_json();
    assert!(ops.contains("Internal error") && ops.contains("kaboom"), "{ops}");
}

#[test]
fn term_lines_and_cursor() {
    let g = term_grid();
    let s = live(panel().kids([&g]));
    g.set_term_lines([(0, vec![TermRun { x: 0, text: "hi".into(), bold: true, ..Default::default() }])]);
    g.set_term_cursor(TermCursor { x: 2, visible: true, shape: Some(CursorShape::Bar), ..Default::default() });
    assert_eq!(
        s.ops_json(),
        r#"[{"id":2,"op":"set","p":{"line:0":[{"x":0,"t":"hi","bo":true}]}},{"id":2,"op":"set","p":{"cursor":{"x":2,"y":0,"v":true,"shape":"bar"}}}]"#
    );
}

#[test]
fn combo_normalize_and_guards() {
    let s = live(panel());
    let _rem = s.on_key("command+option+backspace", || {});
    assert_eq!(s.ops_json(), r#"[{"keys":[{"id":1,"key":"cmd+alt+backspace"}],"op":"keys"}]"#);

    for bad in ["cmmd+k", "k+j", "cmd", "cmd+", "", "+k"] {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let s = live(panel());
            s.on_key(bad, || {});
        }));
        assert!(res.is_err(), "on_key({bad:?}) did not panic");
    }
}

#[test]
fn set_any_non_scalar() {
    let n = label("a");
    let v = serde_json::json!({"X": [1]});
    n.set_prop("k", v.clone());
    n.set_prop("k", v);
}
