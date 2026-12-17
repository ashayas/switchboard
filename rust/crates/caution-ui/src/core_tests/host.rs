//! Ports of tab_test.go, nav_test.go, metrics_test.go and the core parts of
//! host_test.go (FocusedText, Semantics).

use std::cell::RefCell;
use std::rc::Rc;

use caution_gfx::{self as gfx, CmdKind};

use crate::metrics::{apply_metric_tokens, metrics, reset_metrics};
use crate::testutil::*;
use crate::textarea::TextArea;
use crate::textfield::TextField;
use crate::ui::Ui;
use crate::widget::{Core, Key, WidgetId};
use crate::widgets::{Button, Checkbox, Label, Panel};

fn focused_field() -> (Ui, WidgetId, WidgetId) {
    let mut u = real_ui();
    let root = u.create(Panel::new());
    let tf = u.create_with(TextField::new(), Core { frame: Some(gfx::r(10.0, 10.0, 200.0, 28.0)), ..Default::default() });
    u.add(root, tf);
    u.set_root(root);
    u.build_frame(400.0, 300.0);
    u.focus_widget(tf);
    (u, root, tf)
}

fn two_fields() -> (Ui, WidgetId, WidgetId) {
    let (mut u, root, a) = focused_field();
    let b = u.create_with(TextField::new(), Core { frame: Some(gfx::r(10.0, 50.0, 200.0, 28.0)), ..Default::default() });
    u.add(root, b);
    u.build_frame(400.0, 300.0);
    (u, a, b)
}

fn sel(u: &Ui, id: WidgetId) -> (usize, usize) {
    u.downcast::<TextField>(id).map(|t| t.sel_range()).unwrap()
}

#[test]
fn on_tab() {
    let (mut u, a, b) = two_fields();
    let got: Rc<RefCell<(Vec<bool>, String, usize)>> = Default::default();
    let g = got.clone();
    u.with::<TextField, _>(a, |t, _| {
        t.on_tab = Some(Rc::new(move |_, shift, v, c| {
            let mut g = g.borrow_mut();
            g.0.push(shift);
            g.1 = v.to_string();
            g.2 = c;
        }))
    });
    type_text(&mut u, "abc");
    key(&mut u, "Left");
    key(&mut u, "Tab");
    key_with(&mut u, Key { name: "Tab".into(), shift: true, ..Default::default() });
    let g = got.borrow();
    assert_eq!(g.0, vec![false, true]);
    assert_eq!((g.1.as_str(), g.2), ("abc", 2));
    assert_eq!(u.focused(), Some(a));
    assert_ne!(u.focused(), Some(b));
}

#[test]
fn tab_focus() {
    let (mut u, a, b) = two_fields();
    key(&mut u, "Tab");
    assert_eq!(u.focused(), Some(b), "Tab without OnTab did not move focus");
    u.focus_widget(a);
    u.with::<TextField, _>(a, |t, _| t.on_tab = Some(Rc::new(|_, _, _, _| panic!("OnTab fired for Ctrl+Tab"))));
    key_with(&mut u, Key { name: "Tab".into(), ctrl: true, ..Default::default() });
    assert_eq!(u.focused(), Some(b), "Ctrl+Tab did not move focus");
}

#[test]
fn tab_out() {
    let (mut u, a, b) = two_fields();
    u.tab_out(a, 1);
    assert_eq!(u.focused(), Some(b));
    u.tab_out(a, 1);
    assert_eq!(u.focused(), Some(b), "TabOut from an unfocused widget moved focus");
    u.tab_out(b, -1);
    assert_eq!(u.focused(), Some(a));
}

#[test]
fn force_value() {
    let (mut u, _, tf) = focused_field();
    u.char_input('x');
    u.with::<TextField, _>(tf, |t, cx| t.force_value(cx, tf, "héllo wörld"));
    let caret = Rc::new(RefCell::new(0usize));
    let c = caret.clone();
    u.with::<TextField, _>(tf, |t, _| t.on_tab = Some(Rc::new(move |_, _, _, k| *c.borrow_mut() = k)));
    key(&mut u, "Tab");
    // Go reports a byte offset (len of the UTF-8 string is 13; rune count 11)
    let want = "héllo wörld".len();
    let runes = "héllo wörld".chars().count();
    let got = *caret.borrow();
    assert!(got == want || got == runes, "caret = {got}; want {want} (bytes) / {runes} (runes)");
}

#[test]
fn nav_keys() {
    let (mut u, _, a) = focused_field();
    let dirs = Rc::new(RefCell::new(Vec::new()));
    let d = dirs.clone();
    u.with::<TextField, _>(a, |t, _| t.on_nav = Some(Rc::new(move |_, dir| d.borrow_mut().push(dir))));
    type_text(&mut u, "abc");
    for k in ["Left", "Down", "Down", "Up"] {
        key(&mut u, k);
    }
    assert_eq!(*dirs.borrow(), vec![1, 1, -1]);
    assert_eq!(sel(&u, a).1, 2, "caret where Left left it");
}

#[test]
fn nav_caret() {
    let (mut u, _, a) = focused_field();
    type_text(&mut u, "abc");
    key(&mut u, "Up");
    assert_eq!(sel(&u, a).1, 0, "Up without OnNav moves the caret home");
    u.with::<TextField, _>(a, |t, _| t.on_nav = Some(Rc::new(|_, _| panic!("OnNav fired for Shift+Down"))));
    key_with(&mut u, Key { name: "Down".into(), shift: true, ..Default::default() });
    assert_eq!(sel(&u, a), (0, 3));
}

#[test]
fn focused_text() {
    let mut u = fake_ui();
    let mut tf = TextField::new();
    tf.placeholder = "name".into();
    tf.value = "ab".into();
    let f = u.create(tf);
    let a = u.create(TextArea::new());
    let root = u.create(Panel::new());
    u.add(root, f);
    u.add(root, a);
    u.root = Some(root);
    layout(&mut u, root, 400.0, 300.0);
    assert!(u.focused_text().is_none());
    u.set_focus(Some(f), false);
    let st = u.focused_text().unwrap();
    assert_eq!((st.value.as_str(), st.placeholder.as_str(), st.multiline), ("ab", "name", false));
    assert_eq!(st.bounds, u.bounds(f));
    u.set_focus(Some(a), false);
    assert!(u.focused_text().unwrap().multiline);
}

#[test]
fn semantics() {
    let mut u = fake_ui();
    let root = u.create(Panel::new());
    let l = u.create(Label::new("hi", gfx::new_font(13.0, Default::default()), None));
    let p = u.create(Panel::new());
    let btn = u.create(Button::new("go"));
    let mut cbw = Checkbox::new("opt");
    cbw.checked = true;
    let cb = u.create(cbw);
    let mut sec = TextField::new();
    sec.sensitive = true;
    sec.value = "hunter2".into();
    let secret = u.create(sec);
    for k in [l, p, btn, cb, secret] {
        u.add(root, k);
    }
    u.root = Some(root);
    layout(&mut u, root, 400.0, 300.0);
    u.set_focus(Some(btn), false);
    let nodes = u.semantics();
    let roles: Vec<&str> = nodes.iter().map(|n| n.semantic.role.as_str()).collect();
    assert_eq!(roles, ["text", "button", "checkbox", "textbox"]);
    assert!(nodes[1].focused && !nodes[0].focused);
    assert!(nodes[2].semantic.checked && nodes[3].semantic.value.is_empty());
    let again = u.semantics();
    for (a, b) in nodes.iter().zip(&again) {
        assert!(a.id == b.id && a.id != 0, "ids drifted");
    }
    let clicks = Rc::new(RefCell::new(0));
    let c = clicks.clone();
    let cbk: crate::Callback = Rc::new(move |_| *c.borrow_mut() += 1);
    u.with::<Button, _>(btn, |b, _| b.on_click = Some(cbk.clone()));
    u.core_mut(btn).unwrap().on_click = Some(cbk);
    u.set_focus(None, false);
    u.activate(btn, -1);
    assert_eq!(*clicks.borrow(), 1);
    assert_eq!(u.focused(), Some(btn));
}

// ---- metrics_test.go ----

#[test]
fn metrics_rebuild() {
    reset_metrics();
    let mut u = fake_ui();
    let root = u.create(Panel::new());
    let btn = u.create_with(Button::new("Save"), Core { frame: Some(gfx::r(10.0, 10.0, 96.0, 32.0)), ..Default::default() });
    let lbl = u.create_with(
        Label::new("quiet", gfx::new_font(13.0, Default::default()), None),
        Core { frame: Some(gfx::r(10.0, 60.0, 120.0, 18.0)), ..Default::default() },
    );
    u.add(root, btn);
    u.add(root, lbl);
    u.root = Some(root);
    u.build_frame(400.0, 300.0);
    u.build_frame(400.0, 300.0);
    assert!(u.reused() > 0, "the quiet frame spliced nothing");
    u.apply_metrics([("radius.control", 0.0)]);
    let third = u.build_frame(400.0, 300.0).cmds.clone();
    assert_eq!(u.reused(), 0, "frame after a metrics patch spliced retained commands");
    let (mut rounded, mut square) = (0, 0);
    for c in third.iter().filter(|c| matches!(c.kind, CmdKind::Rect | CmdKind::Shadow)) {
        if c.radii.tl > 0.0 {
            rounded += 1
        } else {
            square += 1
        }
    }
    assert!(rounded == 0 && square > 0, "{rounded} rounded / {square} square");
    reset_metrics();
}

#[test]
fn metrics_relayout_button() {
    reset_metrics();
    let mut u = fake_ui();
    let root = u.create(Panel::new());
    let btn = u.create(Button::new("Go"));
    u.add(root, btn);
    u.root = Some(root);
    u.build_frame(400.0, 400.0);
    let b = u.bounds(btn);
    assert_eq!((b.w, b.h), (14.0 + 2.0 * 16.0, 32.0));
    u.apply_metrics([("control.height", 26.0), ("control.padX", 10.0), ("row.height", 22.0)]);
    u.build_frame(400.0, 400.0);
    let b = u.bounds(btn);
    assert_eq!((b.w, b.h), (14.0 + 2.0 * 10.0, 26.0), "stale size memo?");
    reset_metrics();
}

#[test]
fn metrics_epoch() {
    reset_metrics();
    let mut u = fake_ui();
    let before = u.measure_epoch();
    u.apply_metrics([("border.width", 2.0)]);
    assert_ne!(u.measure_epoch(), before);
    reset_metrics();
}

#[test]
fn unknown_metric() {
    reset_metrics();
    apply_metric_tokens([("radius.control", 3.0), ("no.such.token", 99.0)]);
    assert_eq!(metrics().radius_control, 3.0);
    assert_eq!(metrics().control_height, 32.0, "unknown token wiped the rest of the table");
    reset_metrics();
}

#[test]
fn checkbox_radius() {
    reset_metrics();
    assert_eq!(metrics().checkbox_radius(), metrics().radius_control);
    apply_metric_tokens([("checkbox.size", 14.0)]);
    assert_eq!(metrics().checkbox_radius(), 14.0f32 / 3.0);
    apply_metric_tokens([("radius.control", 0.0)]);
    assert_eq!(metrics().checkbox_radius(), 0.0);
    reset_metrics();
}
