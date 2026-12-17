use std::cell::Cell;
use std::rc::Rc;

use super::fixtures::*;
use crate::testutil::*;
use crate::widget::Core;

#[test]
fn click_runs_on_click() {
    let mut u = fake_ui();
    let root = panel(&mut u);
    let hits = Rc::new(Cell::new(0));
    let h = hits.clone();
    let b = u.create_with(
        TButton { default: false },
        Core { on_click: Some(Rc::new(move |_| h.set(h.get() + 1))), ..Default::default() },
    );
    u.add(root, b);
    mount(&mut u, root);
    click_on(&mut u, b);
    assert_eq!(hits.get(), 1);
    assert_eq!(u.focused(), Some(b));
    // keyboard activation only when not click-focused
    assert!(!key(&mut u, "Enter") || hits.get() == 1);
}

#[test]
fn default_button_enter() {
    let mut u = fake_ui();
    let root = panel(&mut u);
    let dlg = u.create(TDialog);
    let hits = Rc::new(Cell::new(0));
    let h = hits.clone();
    let b = u.create_with(
        TButton { default: true },
        Core { on_click: Some(Rc::new(move |_| h.set(h.get() + 1))), ..Default::default() },
    );
    u.add(dlg, b);
    u.add(root, dlg);
    mount(&mut u, root);
    assert!(key(&mut u, "Enter"));
    assert_eq!(hits.get(), 1);
}

#[test]
fn key_combos() {
    let mut u = fake_ui();
    let root = panel(&mut u);
    mount(&mut u, root);
    let got = Rc::new(Cell::new(0));
    let g = got.clone();
    u.key_combos.insert("cmd+shift+k".into(), 7);
    u.key_combos.insert("shift+a".into(), 9);
    u.on_key_combo = Some(Rc::new(move |_, id| g.set(id)));
    assert!(combo(&mut u, "cmd+shift+K"));
    assert_eq!(got.get(), 7);
    type_text(&mut u, "A");
    assert_eq!(got.get(), 9);
}

#[test]
fn tooltip_delay() {
    let mut u = fake_ui();
    let root = panel(&mut u);
    let t = panel_with(&mut u, Core { tip: "hello".into(), frame: Some(caution_gfx::r(0.0, 0.0, 50.0, 50.0)), ..Default::default() });
    u.add(root, t);
    advance(&mut u, std::time::Duration::ZERO);
    mount(&mut u, root);
    u.pointer_move(10.0, 10.0);
    assert!(tick_in(&u).is_some());
    assert!(text_at(&frame(&mut u), "hello").is_none());
    advance(&mut u, std::time::Duration::from_millis(700));
    assert!(text_at(&frame(&mut u), "hello").is_some());
}
