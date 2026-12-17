use std::time::Duration;

use caution_gfx as gfx;

use super::fixtures::*;
use crate::containers::{Align, Dock, Flow, ScrollView, Stack};
use crate::testutil::*;
use crate::widget::{Anchors, Core, DockSide, SizeKind, StackSize};

#[test]
fn anchors_stretch() {
    let mut u = fake_ui();
    let root = panel(&mut u);
    let c = panel(&mut u);
    u.add(root, c);
    u.core_mut(c).unwrap().anchors =
        Some(Anchors { left: f(10.0), right: f(20.0), top: f(5.0), bottom: f(5.0), ..Default::default() });
    layout(&mut u, root, 200.0, 100.0);
    want_bounds(&u, c, 10.0, 5.0, 170.0, 90.0);
}

#[test]
fn anchors_pin() {
    let mut u = fake_ui();
    let root = panel(&mut u);
    let c = panel(&mut u);
    u.add(root, c);
    {
        let k = u.core_mut(c).unwrap();
        k.width = f(50.0);
        k.height = f(20.0);
        k.anchors = Some(Anchors { right: f(10.0), bottom: f(10.0), ..Default::default() });
    }
    layout(&mut u, root, 200.0, 100.0);
    want_bounds(&u, c, 140.0, 70.0, 50.0, 20.0);
    u.core_mut(c).unwrap().width = f(500.0);
    u.invalidate_layout(c);
    layout(&mut u, root, 200.0, 100.0);
    want_bounds(&u, c, 0.0, 70.0, 190.0, 20.0);
}

#[test]
fn anchors_center() {
    let mut u = fake_ui();
    let root = panel(&mut u);
    let c = panel(&mut u);
    u.add(root, c);
    {
        let k = u.core_mut(c).unwrap();
        k.width = f(40.0);
        k.height = f(20.0);
        k.anchors = Some(Anchors { center_x: f(0.0), center_y: f(-10.0), ..Default::default() });
    }
    layout(&mut u, root, 200.0, 100.0);
    want_bounds(&u, c, 80.0, 30.0, 40.0, 20.0);
}

#[test]
fn dock_order() {
    let mut u = fake_ui();
    let d = u.create(Dock::new());
    let top = panel_with(&mut u, Core { height: f(30.0), dock: DockSide::Top, ..Default::default() });
    let left = panel_with(&mut u, Core { width: f(50.0), dock: DockSide::Left, ..Default::default() });
    let fl = panel_with(&mut u, Core { dock: DockSide::Fill, ..Default::default() });
    u.add(d, top);
    u.add(d, left);
    u.add(d, fl);
    layout(&mut u, d, 200.0, 100.0);
    want_bounds(&u, top, 0.0, 0.0, 200.0, 30.0);
    want_bounds(&u, left, 0.0, 30.0, 50.0, 70.0);
    want_bounds(&u, fl, 50.0, 30.0, 150.0, 70.0);
}

#[test]
fn stack_weights() {
    let mut u = fake_ui();
    let mut st = Stack::vstack();
    st.spacing = 0.0;
    st.align = Align::Stretch;
    let s = u.create(st);
    let ss = |kind, px, weight| Core { stack_size: StackSize { kind, px, weight }, ..Default::default() };
    let a = panel_with(&mut u, ss(SizeKind::Fixed, 20.0, 0.0));
    let b = panel_with(&mut u, ss(SizeKind::Fill, 0.0, 1.0));
    let c = panel_with(&mut u, ss(SizeKind::Fill, 0.0, 3.0));
    u.add(s, a);
    u.add(s, b);
    u.add(s, c);
    layout(&mut u, s, 100.0, 100.0);
    want_bounds(&u, a, 0.0, 0.0, 100.0, 20.0);
    want_bounds(&u, b, 0.0, 20.0, 100.0, 20.0);
    want_bounds(&u, c, 0.0, 40.0, 100.0, 60.0);
}

#[test]
fn flow() {
    let mut u = fake_ui();
    let mut st = Stack::vstack();
    st.spacing = 0.0;
    st.align = Align::Stretch;
    let root = u.create(st);
    let mut fl = Flow::new();
    fl.gap = 4.0;
    fl.row_gap = Some(6.0);
    fl.padding = 2.0;
    let fw = u.create(fl);
    u.add(root, fw);
    let mut kids = Vec::new();
    for s in ["aaaa", "bbbbbb", "cc", "dddddddddddddddddddd"] {
        let l = label(&mut u, s);
        u.add(fw, l);
        kids.push(l);
    }
    let tall = panel_with(&mut u, Core { width: f(10.0), height: f(20.0), ..Default::default() });
    u.add(fw, tall);
    u.core_mut(kids[1]).unwrap().on_click = Some(std::rc::Rc::new(|_| {}));
    layout(&mut u, root, 90.0, 300.0);

    want_bounds(&u, kids[0], 2.0, 2.0, 28.0, 13.0);
    want_bounds(&u, kids[1], 34.0, 2.0, 42.0, 13.0);
    want_bounds(&u, kids[2], 2.0, 21.0, 14.0, 13.0);
    want_bounds(&u, kids[3], 2.0, 40.0, 86.0, 13.0);
    want_bounds(&u, tall, 2.0, 59.0, 10.0, 20.0);
    want_bounds(&u, fw, 0.0, 0.0, 90.0, 81.0);
    assert_eq!(u.hit_test(root, 40.0, 5.0), Some(kids[1]));
}

#[test]
fn stick_bottom() {
    let mut u = fake_ui();
    let sv = ScrollView::create(&mut u);
    u.with::<ScrollView, _>(sv, |s, _| s.stick_bottom = true);
    let content = panel_with(
        &mut u,
        Core { height: f(500.0), anchors: Some(Anchors { left: f(0.0), right: f(0.0), top: f(0.0), ..Default::default() }), ..Default::default() },
    );
    u.add(sv, content);
    layout(&mut u, sv, 100.0, 200.0);
    let sy = |u: &crate::Ui| u.downcast::<ScrollView>(sv).unwrap().scroller.scroll_y;
    assert_eq!(sy(&u), 300.0, "initial ScrollY");
    u.core_mut(content).unwrap().height = f(700.0);
    layout(&mut u, sv, 100.0, 200.0);
    assert_eq!(sy(&u), 500.0, "after growth");
    u.scroll_by(sv, -100.0);
    u.core_mut(content).unwrap().height = f(900.0);
    layout(&mut u, sv, 100.0, 200.0);
    assert_eq!(sy(&u), 400.0, "scrolled away");
}

#[test]
fn dialog_tab_trap() {
    let mut u = fake_ui();
    let root = panel(&mut u);
    let bg = button(&mut u);
    u.add(root, bg);
    let dlg = u.create(TDialog);
    let in_a = button(&mut u);
    let in_b = button(&mut u);
    u.add(dlg, in_a);
    u.add(dlg, in_b);
    u.add(root, dlg);
    u.set_root(root);
    layout(&mut u, root, 400.0, 300.0);
    u.move_focus(1);
    assert_eq!(u.focused(), Some(in_a));
    u.move_focus(1);
    assert_eq!(u.focused(), Some(in_b));
    u.move_focus(1);
    assert_eq!(u.focused(), Some(in_a), "Tab must wrap inside the dialog");
}

#[test]
fn tab_scroll() {
    let mut u = fake_ui();
    let sv = ScrollView::create(&mut u);
    let one = button(&mut u);
    let two = button(&mut u);
    u.core_mut(one).unwrap().anchors = Some(Anchors { left: f(0.0), top: f(0.0), ..Default::default() });
    u.core_mut(two).unwrap().anchors = Some(Anchors { left: f(0.0), top: f(500.0), ..Default::default() });
    u.add(sv, one);
    u.add(sv, two);
    u.set_root(sv);
    layout(&mut u, sv, 200.0, 100.0);
    let sy = |u: &crate::Ui| u.downcast::<ScrollView>(sv).unwrap().scroller.scroll_y;
    u.move_focus(1);
    assert_eq!(sy(&u), 0.0);
    u.move_focus(1);
    assert_eq!(sy(&u), 432.0);
}

#[test]
fn theme_tween() {
    crate::theme::reset_theme();
    let mut u = fake_ui();
    advance(&mut u, Duration::ZERO);
    crate::theme::apply_theme([("accent", "#000000")]);
    u.animate_theme([("accent", "#ffffff")]);
    u.build_frame(100.0, 100.0);
    assert!(crate::theme::color(crate::T::Accent).r <= 0.5, "tween jumped straight to the target");
    assert!(u.tick_in().is_some(), "an active tween must keep the shell awake");
    advance(&mut u, Duration::from_millis(220));
    u.build_frame(100.0, 100.0);
    let c = crate::theme::color(crate::T::Accent);
    assert!(c.r == 1.0 && c.g == 1.0 && c.b == 1.0, "tween did not land: {c:?}");
    assert!(u.tween.is_none());
    crate::theme::reset_theme();
}

#[test]
fn request_reveal() {
    let mut u = fake_ui();
    let sv = ScrollView::create(&mut u);
    let far = button(&mut u);
    u.core_mut(far).unwrap().anchors = Some(Anchors { left: f(0.0), top: f(900.0), ..Default::default() });
    u.add(sv, far);
    u.set_root(sv);
    layout(&mut u, sv, 200.0, 100.0);
    u.request_reveal(far);
    u.build_frame(200.0, 100.0);
    assert!(u.downcast::<ScrollView>(sv).unwrap().scroller.scroll_y != 0.0);
}

#[test]
fn request_focus() {
    let mut u = fake_ui();
    let root = panel(&mut u);
    let b = button(&mut u);
    u.add(root, b);
    u.set_root(root);
    layout(&mut u, root, 200.0, 100.0);
    u.request_focus(b);
    u.build_frame(200.0, 100.0);
    assert_eq!(u.focused(), Some(b));
}

#[test]
fn reflow_slide() {
    let mut u = fake_ui();
    let root = panel(&mut u);
    let c = panel(&mut u);
    u.add(root, c);
    u.core_mut(c).unwrap().frame = Some(gfx::r(0.0, 0.0, 100.0, 30.0));
    layout(&mut u, root, 200.0, 400.0);
    u.anim_walk(root, 0.016);
    want_bounds(&u, c, 0.0, 0.0, 100.0, 30.0);

    u.core_mut(c).unwrap().frame = Some(gfx::r(0.0, 100.0, 100.0, 30.0));
    layout(&mut u, root, 200.0, 400.0);
    u.structural = true;
    u.anim_walk(root, 0.016);
    u.structural = false;
    let y = u.bounds(c).y;
    assert!((0.0..100.0).contains(&y), "mid-slide y = {y}");
    let mut prev = y;
    for _ in 0..20 {
        layout(&mut u, root, 200.0, 400.0);
        u.anim_walk(root, 0.02);
        let y = u.bounds(c).y;
        assert!(y >= prev, "slide reversed: {y} after {prev}");
        prev = y;
    }
    want_bounds(&u, c, 0.0, 100.0, 100.0, 30.0);
    u.core_mut(c).unwrap().frame = Some(gfx::r(50.0, 100.0, 100.0, 30.0));
    layout(&mut u, root, 200.0, 400.0);
    u.anim_walk(root, 0.016);
    want_bounds(&u, c, 50.0, 100.0, 100.0, 30.0);
}

#[test]
fn insert_fade() {
    let mut u = fake_ui();
    let root = panel(&mut u);
    let a = panel(&mut u);
    u.add(root, a);
    layout(&mut u, root, 200.0, 100.0);
    u.anim_walk(root, 0.016);
    assert_eq!(u.core(a).unwrap().fade_r, 0.0);
    let ins = panel(&mut u);
    u.add(root, ins);
    layout(&mut u, root, 200.0, 100.0);
    u.structural = true;
    u.anim_walk(root, 0.016);
    u.structural = false;
    let fr = u.core(ins).unwrap().fade_r;
    assert!(fr > 0.0 && fr < 1.0, "inserted fadeR = {fr}");
    for _ in 0..20 {
        layout(&mut u, root, 200.0, 100.0);
        u.anim_walk(root, 0.02);
    }
    assert_eq!(u.core(ins).unwrap().fade_r, 0.0);
}

#[test]
fn subtree_fade() {
    let mut u = fake_ui();
    let root = panel(&mut u);
    layout(&mut u, root, 200.0, 100.0);
    u.anim_walk(root, 0.016);
    let row = panel(&mut u);
    let lbl = label(&mut u, "hi");
    u.add(row, lbl);
    u.add(root, row);
    layout(&mut u, root, 200.0, 100.0);
    u.structural = true;
    u.anim_walk(root, 0.016);
    u.structural = false;
    assert!(u.core(row).unwrap().fade_r > 0.0);
    assert_eq!(u.core(lbl).unwrap().fade_r, 0.0);
}

#[test]
fn tree_ops() {
    let mut u = fake_ui();
    let a = panel(&mut u);
    let b = panel(&mut u);
    let c = panel(&mut u);
    u.add(a, b);
    u.add(b, c);
    assert!(!u.move_kid(a, c, 0), "cycle must be refused");
    assert!(u.move_kid(c, a, 0));
    assert_eq!(u.kids(a), &[c, b]);
    u.remove(b);
    assert!(!u.exists(b));
    assert_eq!(u.kids(a), &[c]);
    let d = panel(&mut u);
    assert_ne!(d, b, "reused slot must get a new generation");
    assert!(u.core(b).is_none());
}
