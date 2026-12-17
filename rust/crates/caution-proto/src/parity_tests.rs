//! Go parity test suite for `caution/terminal/proto` running against real
//! `caution-ui`, `caution-text`, and `caution-gfx`.
//!
//! Covers: `auth_test.go`, `debounce_test.go`, `fonts_test.go`, `inflate_test.go`,
//! `motion_test.go`, `move_test.go`, `richtext_test.go`, `selection_test.go`,
//! `sounds_test.go`, `status_test.go`, `tab_test.go`, `viewport_test.go`,
//! plus client pump/dirty/wake/status/banner/request/27-widget coverage.
use crate::{
    channel_pair, channel_pair_with_wake, menubar_spec, Config, Hooks, MenuItem, MenuSpec,
    StatusSpec, Transport, UiSession, FONT_WAIT, START_WAIT,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use caution_gfx::{self as gfx, CmdKind, DisplayList, Font, FontOpts};
use caution_text::{Registry, Shaper};
use caution_ui::{
    containers::{Axis, ScrollView},
    controls::{Progress, RadioGroup, Slider, Tabs},
    dialog::Dialog,
    extras::{ImageView, Select, ShaderPane},
    glass::Glass,
    grid::Grid,
    richtext::RichText,
    splitview::SplitView,
    tableview::TableView,
    termgrid::TermGrid,
    textarea::TextArea,
    textfield::TextField,
    theme::{self, T},
    widgets::{Button, Checkbox, Label, Panel},
    Key, Run, Ui,
};
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

fn zero_measure_ui() -> Ui {
    let mut ui = Ui::new();
    ui.measure = Some(Arc::new(|_: &Font, _: &str| Arc::new(Run::default())));
    ui
}

fn drain_sent(peer: &mut impl Transport) -> Vec<Value> {
    let mut out = Vec::new();
    while let Ok(Some(raw)) = peer.receive() {
        out.push(serde_json::from_slice(&raw).unwrap());
    }
    out
}

fn shaper_measure(shaper: Arc<Mutex<Shaper>>) -> caution_ui::MeasureFn {
    Arc::new(move |f: &Font, s: &str| shaper.lock().unwrap().shape(f, 2.0, s))
}

fn read_estedad_vf() -> Vec<u8> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../caution-text/testdata/Estedad-VF.ttf"
    );
    std::fs::read(path).expect("Estedad-VF.ttf must exist in caution-text/testdata")
}

// ===========================================================================
// inflate_test.go

#[test]
fn inflate_field_echo() {
    let now = Instant::now();
    let mut s = UiSession::new(zero_measure_ui(), Config::default(), Hooks::default());
    s.handle_message(
        &json!({"t":"mount","root":{"id":1,"type":"textfield","p":{"value":"draft"}}}),
        now,
    );
    let w = s.widget_id(1).unwrap();
    s.ui_mut().downcast_mut::<TextField>(w).unwrap().focused = true;

    s.apply_patch_op(&json!({"op":"set","id":1,"p":{"value":"server"}}), now);
    assert_eq!(s.ui().downcast::<TextField>(w).unwrap().value, "draft");

    s.apply_patch_op(
        &json!({"op":"cmd","id":1,"cmd":"value","value":"$1,000"}),
        now,
    );
    assert_eq!(s.ui().downcast::<TextField>(w).unwrap().value, "$1,000");

    s.apply_patch_op(&json!({"op":"cmd","id":1,"cmd":"clear"}), now);
    assert_eq!(s.ui().downcast::<TextField>(w).unwrap().value, "");
}

#[test]
fn inflate_textarea_echo() {
    let now = Instant::now();
    let mut s = UiSession::new(zero_measure_ui(), Config::default(), Hooks::default());
    s.handle_message(
        &json!({"t":"mount","root":{"id":1,"type":"textarea","p":{"value":"a\nb"}}}),
        now,
    );
    let w = s.widget_id(1).unwrap();
    s.ui_mut().downcast_mut::<TextArea>(w).unwrap().field.focused = true;

    s.apply_patch_op(&json!({"op":"set","id":1,"p":{"value":"x"}}), now);
    assert_eq!(s.ui().downcast::<TextArea>(w).unwrap().field.value, "a\nb");

    s.apply_patch_op(&json!({"op":"cmd","id":1,"cmd":"value","value":"x\ny"}), now);
    assert_eq!(s.ui().downcast::<TextArea>(w).unwrap().field.value, "x\ny");
}

#[test]
fn inflate_mount_focus() {
    let now = Instant::now();
    let mut s = UiSession::new(zero_measure_ui(), Config::default(), Hooks::default());
    s.handle_message(
        &json!({
            "t": "mount",
            "focus": 2,
            "root": {
                "id": 1,
                "type": "panel",
                "kids": [{"id": 2, "type": "textfield"}]
            }
        }),
        now,
    );
    let _ = s.build_frame(400.0, 300.0);
    let w2 = s.widget_id(2).unwrap();
    assert!(s.ui().is_focused(w2), "mount did not focus node 2");
}

#[test]
fn inflate_remove_subtree() {
    let now = Instant::now();
    let mut s = UiSession::new(zero_measure_ui(), Config::default(), Hooks::default());
    s.handle_message(
        &json!({
            "t": "mount",
            "root": {
                "id": 1,
                "type": "panel",
                "kids": [
                    {"id": 2, "type": "panel", "kids": [{"id": 3, "type": "panel"}]},
                    {"id": 4, "type": "glass", "p": {}}
                ]
            }
        }),
        now,
    );
    let root = s.widget_id(1).unwrap();
    let kept = s.widget_id(4).unwrap();
    s.apply_patch_op(&json!({"op":"remove","id":2}), now);
    assert!(s.widget_id(2).is_none());
    assert!(s.widget_id(3).is_none());
    assert_eq!(s.ui().kids(root), &[kept]);
    let id_of = s
        .ui()
        .downcast::<Glass>(kept)
        .unwrap()
        .id_of
        .clone()
        .expect("glass must have id_of installed");
    assert_eq!(id_of(s.ui(), kept), 4);
}

#[test]
fn inflate_set_reset() {
    let now = Instant::now();
    let mut s = UiSession::new(zero_measure_ui(), Config::default(), Hooks::default());
    s.handle_message(
        &json!({"t":"mount","root":{"id":1,"type":"split","p":{"pos":120.0,"pinEnd":true}}}),
        now,
    );
    let w = s.widget_id(1).unwrap();

    s.apply_patch_op(&json!({"op":"set","id":1,"p":{"minA":40.0}}), now);
    {
        let sv = s.ui().downcast::<SplitView>(w).unwrap();
        assert_eq!(sv.pos, 120.0);
        assert!(sv.pin_end);
        assert_eq!(sv.min_a, 40.0);
    }

    s.apply_patch_op(&json!({"op":"set","id":1,"p":{"pos":null,"pinEnd":null}}), now);
    {
        let sv = s.ui().downcast::<SplitView>(w).unwrap();
        assert_eq!(sv.pos, 300.0);
        assert!(!sv.pin_end);
    }

    s.apply_patch_op(&json!({"op":"set","id":1,"p":{"width":200.0}}), now);
    assert_eq!(s.ui().core(w).unwrap().width, Some(200.0));
    s.apply_patch_op(&json!({"op":"set","id":1,"p":{"width":null}}), now);
    assert_eq!(s.ui().core(w).unwrap().width, None);
}

#[test]
fn inflate_uniform_damage() {
    let now = Instant::now();
    let mut s = UiSession::new(zero_measure_ui(), Config::default(), Hooks::default());
    s.handle_message(
        &json!({
            "t": "mount",
            "root": {"id": 1, "type": "shader", "p": {"frag": "f", "uniforms": {"u_now": 1.0}}}
        }),
        now,
    );
    let w = s.widget_id(1).unwrap();
    s.ui_mut().set_bounds(w, gfx::r(0.0, 0.0, 100.0, 100.0));
    let view = gfx::r(0.0, 0.0, 200.0, 200.0);

    let mut before = DisplayList::new();
    s.ui_mut().with_widget(w, |widget, ui| {
        widget.paint_self(ui, w, &mut before);
    });

    s.apply_patch_op(&json!({"op":"set","id":1,"p":{"uniforms":{"u_now":2.0}}}), now);

    let mut after = DisplayList::new();
    s.ui_mut().with_widget(w, |widget, ui| {
        widget.paint_self(ui, w, &mut after);
    });

    let damage = gfx::diff_damage(Some(&before), Some(&after), view, &[]);
    assert!(
        !matches!(damage, Some(ref r) if r.is_empty()),
        "a uniform set left the last frame's display list equal to the next"
    );
}

#[test]
fn inflate_panel_click() {
    let now = Instant::now();
    let (client, mut server) = channel_pair();
    let mut s = UiSession::new(zero_measure_ui(), Config::default(), Hooks::default());
    s.attach(Box::new(client));
    s.handle_message(
        &json!({
            "t": "mount",
            "root": {
                "id": 1,
                "type": "panel",
                "p": {"on": ["click"]},
                "kids": [{"id": 2, "type": "label", "p": {"text": "hi"}}]
            }
        }),
        now,
    );
    let root = s.widget_id(1).unwrap();
    let label = s.widget_id(2).unwrap();
    s.ui_mut().set_bounds(root, gfx::r(0.0, 0.0, 100.0, 50.0));
    s.ui_mut().set_bounds(label, gfx::r(10.0, 10.0, 40.0, 20.0));

    s.pointer_down(20.0, 15.0, now);
    s.pointer_up(20.0, 15.0, now);
    s.pointer_down(20.0, 15.0, now);
    s.pointer_up(200.0, 15.0, now);
    s.key_down(&Key { name: "Tab".into(), ..Default::default() }, now);
    s.key_down(&Key { name: "Enter".into(), ..Default::default() }, now);

    let clicks: Vec<i64> = drain_sent(&mut server)
        .into_iter()
        .filter(|m| m["ev"] == "click")
        .map(|m| m["id"].as_i64().unwrap())
        .collect();
    assert_eq!(clicks, vec![1, 1]);

    s.apply_patch_op(&json!({"op":"set","id":1,"p":{"on":[]}}), now);
    s.pointer_down(20.0, 15.0, now);
    s.pointer_up(20.0, 15.0, now);
    assert!(drain_sent(&mut server).is_empty(), "click fired after unsubscribe");
}

#[test]
fn inflate_disabled() {
    let now = Instant::now();
    let (client, mut server) = channel_pair();
    let mut s = UiSession::new(zero_measure_ui(), Config::default(), Hooks::default());
    s.attach(Box::new(client));
    s.handle_message(
        &json!({
            "t": "mount",
            "root": {
                "id": 1,
                "type": "panel",
                "kids": [{
                    "id": 2,
                    "type": "button",
                    "p": {"label": "go", "on": ["click"], "disabled": true}
                }]
            }
        }),
        now,
    );
    let root = s.widget_id(1).unwrap();
    let btn = s.widget_id(2).unwrap();
    s.ui_mut().set_bounds(root, gfx::r(0.0, 0.0, 100.0, 50.0));
    s.ui_mut().set_bounds(btn, gfx::r(10.0, 10.0, 40.0, 20.0));

    s.pointer_down(20.0, 15.0, now);
    s.pointer_up(20.0, 15.0, now);
    s.key_down(&Key { name: "Tab".into(), ..Default::default() }, now);
    s.key_down(&Key { name: "Enter".into(), ..Default::default() }, now);
    assert!(drain_sent(&mut server).is_empty());
    assert!(!s.ui().is_focused(btn));

    let sem = s.semantics();
    assert_eq!(sem.len(), 1);
    assert!(sem[0].semantic.disabled);

    s.apply_patch_op(&json!({"op":"set","id":2,"p":{"disabled":false}}), now);
    s.pointer_down(20.0, 15.0, now);
    s.pointer_up(20.0, 15.0, now);
    let clicks: Vec<i64> = drain_sent(&mut server)
        .into_iter()
        .filter(|m| m["ev"] == "click")
        .map(|m| m["id"].as_i64().unwrap())
        .collect();
    assert_eq!(clicks, vec![2]);
}

// ===========================================================================
// move_test.go

fn has_fade(dl: &DisplayList) -> bool {
    dl.cmds.iter().any(|c| {
        c.kind == CmdKind::LayerEnd && c.uniforms.iter().any(|(k, _)| k.as_ref() == "u_fade")
    })
}

#[test]
fn move_preserves_state_and_does_not_fade() {
    let now = Instant::now();
    let mut ui = zero_measure_ui();
    ui.set_clock(Some(now));
    let mut s = UiSession::new(ui, Config::default(), Hooks::default());
    s.handle_message(
        &json!({
            "t": "mount",
            "root": {
                "id": 1,
                "type": "vstack",
                "kids": [
                    {
                        "id": 2,
                        "type": "scroll",
                        "p": {"height": 100.0},
                        "kids": [{"id": 3, "type": "panel", "p": {"height": 1000.0}}]
                    },
                    {"id": 4, "type": "textfield"},
                    {"id": 5, "type": "vstack"}
                ]
            }
        }),
        now,
    );
    let _ = s.build_frame(400.0, 400.0);

    let root = s.widget_id(1).unwrap();
    let sv_id = s.widget_id(2).unwrap();
    let tf_id = s.widget_id(4).unwrap();
    let dst_id = s.widget_id(5).unwrap();
    s.ui_mut().downcast_mut::<ScrollView>(sv_id).unwrap().scroller.scroll_y = 300.0;
    s.ui_mut()
        .with::<TextField, _>(tf_id, |tf, ui| tf.force_value(ui, tf_id, "typed"));

    s.handle_message(
        &json!({
            "t": "patch",
            "seq": 1,
            "ops": [{"op":"insert","parent":5,"index":0,"node":{"id":6,"type":"panel","p":{"height":10.0}}}]
        }),
        now,
    );
    assert!(
        has_fade(s.build_frame(400.0, 400.0)),
        "an inserted widget did not fade, so this test cannot see a fade"
    );

    s.handle_message(
        &json!({"t":"patch","seq":2,"ops":[{"op":"remove","id":6}]}),
        now,
    );
    let _ = s.build_frame(400.0, 400.0);

    s.handle_message(
        &json!({
            "t": "patch",
            "seq": 3,
            "ops": [
                {"op":"move","id":2,"parent":5,"index":0},
                {"op":"move","id":4,"parent":1,"index":0}
            ]
        }),
        now,
    );
    assert!(!has_fade(s.build_frame(400.0, 400.0)), "a moved widget faded in");
    assert_eq!(s.widget_id(2), Some(sv_id));
    assert_eq!(s.widget_id(4), Some(tf_id));
    assert_eq!(s.ui().parent(sv_id), Some(dst_id));
    assert_eq!(s.ui().kids(dst_id)[0], sv_id);
    assert_eq!(s.ui().kids(root)[0], tf_id);
    assert_eq!(
        s.ui().downcast::<ScrollView>(sv_id).unwrap().scroller.scroll_y,
        300.0
    );
    assert_eq!(s.ui().downcast::<TextField>(tf_id).unwrap().value, "typed");
}

// ===========================================================================
// richtext_test.go

#[test]
fn richtext_spans_and_span_click() {
    let now = Instant::now();
    let (client, mut server) = channel_pair();
    let mut s = UiSession::new(zero_measure_ui(), Config::default(), Hooks::default());
    s.attach(Box::new(client));
    s.handle_message(
        &json!({
            "t": "mount",
            "root": {
                "id": 1,
                "type": "richtext",
                "p": {
                    "spans": [{"text": "see "}, {"text": "here", "bold": true, "action": "open"}],
                    "on": ["span-click"]
                }
            }
        }),
        now,
    );
    let w = s.widget_id(1).unwrap();
    assert_eq!(s.ui().downcast::<RichText>(w).unwrap().text(), "see here");

    s.apply_patch_op(
        &json!({"op":"set","id":1,"p":{"spans":[{"text":"gone"}]}}),
        now,
    );
    assert_eq!(s.ui().downcast::<RichText>(w).unwrap().text(), "gone");

    let cb = s
        .ui()
        .downcast::<RichText>(w)
        .unwrap()
        .on_span_click
        .clone()
        .unwrap();
    cb(s.ui_mut(), "open");
    s.flush_events(now);
    let sent = drain_sent(&mut server);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["id"], 1);
    assert_eq!(sent[0]["ev"], "span-click");
    assert_eq!(sent[0]["value"], "open");
}

// ===========================================================================
// selection_test.go

#[test]
fn selection_pick() {
    let now = Instant::now();
    let (client, mut server) = channel_pair();
    let mut s = UiSession::new(zero_measure_ui(), Config::default(), Hooks::default());
    s.attach(Box::new(client));
    s.handle_message(
        &json!({
            "t": "mount",
            "root": {
                "id": 1,
                "type": "richtext",
                "p": {
                    "spans": [{"text": "see here"}],
                    "selectionContext": [{"id": 1, "title": "Copy"}],
                    "on": ["selection-context"]
                }
            }
        }),
        now,
    );
    let w = s.widget_id(1).unwrap();
    let items = &s.ui().core(w).unwrap().selection_items;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].title, "Copy");

    let cb = s.ui().core(w).unwrap().on_selection_pick.clone().unwrap();
    cb(s.ui_mut(), 1, 4, 8);
    s.flush_events(now);
    let sent = drain_sent(&mut server);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["ev"], "selection-context");
    assert_eq!(sent[0]["value"], json!({"id": 1, "start": 4, "end": 8}));
}

// ===========================================================================
// tab_test.go

#[test]
fn tab_out_focuses_next_and_prev() {
    let now = Instant::now();
    let mut s = UiSession::new(zero_measure_ui(), Config::default(), Hooks::default());
    s.handle_message(
        &json!({
            "t": "mount",
            "root": {
                "id": 1,
                "type": "panel",
                "kids": [
                    {"id": 2, "type": "textfield"},
                    {"id": 3, "type": "textfield"}
                ]
            }
        }),
        now,
    );
    let a = s.widget_id(2).unwrap();
    let b = s.widget_id(3).unwrap();
    s.ui_mut().focus_widget(a);
    assert!(s.ui().is_focused(a));

    s.apply_patch_op(&json!({"op":"cmd","id":2,"cmd":"tabout","value":"1"}), now);
    assert!(s.ui().is_focused(b), "tabout 1 did not focus next field");

    s.apply_patch_op(&json!({"op":"cmd","id":3,"cmd":"tabout","value":"-1"}), now);
    assert!(s.ui().is_focused(a), "tabout -1 did not focus previous field");
}

// ===========================================================================
// debounce_test.go

#[test]
fn debounce_zero_fires_immediately_from_textfield() {
    let now = Instant::now();
    let (client, mut server) = channel_pair();
    let mut s = UiSession::new(zero_measure_ui(), Config::default(), Hooks::default());
    s.attach(Box::new(client));
    s.handle_message(
        &json!({
            "t": "mount",
            "root": {
                "id": 42,
                "type": "textfield",
                "p": {"debounce": 0.0, "on": ["input"]}
            }
        }),
        now,
    );
    let w = s.widget_id(42).unwrap();
    let cb = s.ui().downcast::<TextField>(w).unwrap().on_input.clone().unwrap();
    cb(s.ui_mut(), "arthur");
    s.flush_events(now);
    let sent = drain_sent(&mut server);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["id"], 42);
    assert_eq!(sent[0]["ev"], "input");
    assert_eq!(sent[0]["value"], "arthur");
}

// ===========================================================================
// motion_test.go

#[test]
fn motion_crossfade() {
    theme::reset_theme();
    let now = Instant::now();
    let mut s = UiSession::new(zero_measure_ui(), Config::default(), Hooks::default());
    s.apply_patch_op(&json!({"op":"motion","motion":"reduced"}), now);
    s.apply_patch_op(&json!({"op":"theme","tokens":{"accent":"#ff0000"}}), now);
    assert_eq!(
        theme::color(T::Accent),
        gfx::hex("#ff0000"),
        "theme crossfaded after a reduced motion op"
    );

    s.apply_patch_op(&json!({"op":"motion","motion":"full"}), now);
    s.apply_patch_op(&json!({"op":"theme","tokens":{"accent":"#00ff00"}}), now);
    assert_ne!(
        theme::color(T::Accent),
        gfx::hex("#00ff00"),
        "theme switched at once after a full motion op"
    );
    theme::reset_theme();
}

// ===========================================================================
// sounds_test.go

#[test]
fn sounds_op_and_preload() {
    let now = Instant::now();
    let preloaded = Rc::new(RefCell::new(Vec::<String>::new()));
    let p_clone = preloaded.clone();
    let mut s = UiSession::new(
        zero_measure_ui(),
        Config::default(),
        Hooks {
            preload_sound: Some(Box::new(move |src| p_clone.borrow_mut().push(src.into()))),
            ..Default::default()
        },
    );
    s.apply_patch_op(
        &json!({"op":"sounds","tokens":{"press":"/a.wav","toggle":"/b.wav"}}),
        now,
    );
    assert_eq!(s.ui().sounds.get("press").map(String::as_str), Some("/a.wav"));
    assert_eq!(s.ui().sounds.get("toggle").map(String::as_str), Some("/b.wav"));
    assert_eq!(preloaded.borrow().len(), 2);

    let mut quiet = UiSession::new(zero_measure_ui(), Config::default(), Hooks::default());
    quiet.apply_patch_op(&json!({"op":"sounds","tokens":{"press":"/a.wav"}}), now);
    assert_eq!(
        quiet.ui().sounds.get("press").map(String::as_str),
        Some("/a.wav")
    );
}

#[test]
fn audio_ops_and_mount_loops() {
    let now = Instant::now();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let preloaded = Rc::new(RefCell::new(Vec::<String>::new()));
    let (l1, l2, p1) = (log.clone(), log.clone(), preloaded.clone());
    let mut s = UiSession::new(
        zero_measure_ui(),
        Config::default(),
        Hooks {
            play: Some(Box::new(move |src, looping| {
                l1.borrow_mut().push(format!("play {src} loop={looping}"))
            })),
            stop: Some(Box::new(move |src| {
                l2.borrow_mut().push(format!("stop {src}"))
            })),
            preload_sound: Some(Box::new(move |src| p1.borrow_mut().push(src.into()))),
            ..Default::default()
        },
    );
    s.apply_patch_op(&json!({"op":"play","src":"/ding.wav"}), now);
    s.apply_patch_op(&json!({"op":"play","src":"/alarm.wav","loop":true}), now);
    s.apply_patch_op(&json!({"op":"stop","src":"/alarm.wav"}), now);
    s.apply_patch_op(&json!({"op":"stop"}), now);
    s.apply_patch_op(&json!({"op":"resource","sounds":["/c.wav","/d.wav"]}), now);
    assert_eq!(
        *log.borrow(),
        vec![
            "play /ding.wav loop=false",
            "play /alarm.wav loop=true",
            "stop /alarm.wav",
            "stop ",
        ]
    );
    assert_eq!(*preloaded.borrow(), vec!["/c.wav", "/d.wav"]);

    log.borrow_mut().clear();
    s.handle_message(
        &json!({"t":"mount","loops":["/alarm.wav","/hum.wav"]}),
        now,
    );
    assert_eq!(
        *log.borrow(),
        vec![
            "stop ",
            "play /alarm.wav loop=true",
            "play /hum.wav loop=true",
        ]
    );
}

// ===========================================================================
// status_test.go

#[test]
fn status_op_decodes_base64_image_and_template() {
    let now = Instant::now();
    let png = vec![0x89u8, b'P', b'N', b'G'];
    let got: Rc<RefCell<Option<StatusSpec>>> = Rc::new(RefCell::new(None));
    let g = got.clone();
    let mut s = UiSession::new(
        zero_measure_ui(),
        Config::default(),
        Hooks {
            set_status: Some(Box::new(move |st| *g.borrow_mut() = st)),
            ..Default::default()
        },
    );
    let op = json!({
        "op": "status",
        "status": {
            "title": "3",
            "image": STANDARD.encode(&png),
            "template": true
        }
    });
    s.apply_patch_op(&op, now);
    let st = got.borrow().clone().expect("status hook must be called");
    assert_eq!(st.title, "3");
    assert_eq!(st.image, png);
    assert!(st.template);
}

// ===========================================================================
// viewport_test.go

#[test]
fn viewport_size_with_real_menubar() {
    let now = Instant::now();
    let (client, mut server) = channel_pair();
    let mut s = UiSession::new(
        zero_measure_ui(),
        Config {
            viewport: Some((800, 600)),
            ..Default::default()
        },
        Hooks {
            set_menu: Some(Box::new(|ui, menus| {
                ui.set_menubar(menubar_spec(&menus), Rc::new(|_, _| {}));
            })),
            ..Default::default()
        },
    );
    s.attach(Box::new(client));
    s.handle_message(&json!({"t":"mount","root":{"id":1,"type":"panel"}}), now);

    s.apply_patch_op(
        &json!({
            "op": "menu",
            "menu": [{"title": "File", "items": [{"id": 1, "title": "Open"}]}]
        }),
        now,
    );
    s.pump(now + Duration::from_millis(300)).unwrap();

    s.apply_patch_op(&json!({"op":"menu","menu":null}), now + Duration::from_millis(310));
    s.pump(now + Duration::from_millis(620)).unwrap();

    let sent = drain_sent(&mut server);
    let resizes: Vec<&Value> = sent.iter().filter(|m| m["ev"] == "resize").collect();
    assert_eq!(resizes.len(), 2);
    let want_h = (600.0 - caution_ui::menubar_h()) as i32;
    assert_eq!(resizes[0]["value"], json!({"w": 800, "h": want_h}));
    assert_eq!(resizes[1]["value"], json!({"w": 800, "h": 600}));

    // Verify app-first menu ordering (Go MenubarSpec).
    let ordered = menubar_spec(&[
        MenuSpec {
            title: "File".into(),
            items: vec![MenuItem { id: 1, title: "Open".into(), ..Default::default() }],
            app: false,
        },
        MenuSpec {
            title: "App".into(),
            items: vec![MenuItem { id: 2, title: "About".into(), ..Default::default() }],
            app: true,
        },
    ]);
    assert_eq!(ordered[0].title.as_ref(), "App");
    assert_eq!(ordered[1].title.as_ref(), "File");
}

// ===========================================================================
// auth_test.go

#[test]
fn denied_stops_retry_and_shows_status() {
    let now = Instant::now();
    let (client, mut server) = channel_pair();
    let mut s = UiSession::new(
        zero_measure_ui(),
        Config {
            url: "ws://caution/ws".into(),
            ..Default::default()
        },
        Hooks::default(),
    );
    s.attach(Box::new(client));
    server.send(br#"{"t":"denied"}"#).unwrap();
    server.close().unwrap();

    // Pump drains `denied`, then sees EOF from the closed peer; denial must suppress reconnect.
    assert!(s.pump(now).is_err());
    assert!(s.dirty());
    assert!(s.session.denied);
    assert!(!s.session.mounted);
    assert!(s.session.reconnect_at.is_none());
    assert!(s.ui().root.is_some(), "denied should display status card");
}

// ===========================================================================
// fonts_test.go

fn font_session() -> (UiSession, Registry, Arc<Mutex<Shaper>>) {
    let data = Arc::new(read_estedad_vf());
    let reg = Registry::new();
    let shaper = Arc::new(Mutex::new(Shaper::new(reg.clone())));
    let mut ui = Ui::new();
    ui.measure = Some(shaper_measure(shaper.clone()));
    let s = UiSession::new(
        ui,
        Config::default(),
        Hooks {
            fonts: Some(reg.clone()),
            fetch: Some(Arc::new(move |src: &str| {
                if src == "/fonts/var.ttf" {
                    Ok((*data).clone())
                } else {
                    Err("not found".into())
                }
            })),
            ..Default::default()
        },
    );
    (s, reg, shaper)
}

fn pump_until(s: &mut UiSession, cond: impl Fn(&UiSession) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let now = Instant::now();
    while !cond(s) {
        assert!(Instant::now() < deadline, "condition never held");
        let _ = s.pump(now);
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn mount_with_fonts(label: &str, srcs: &[&str]) -> Value {
    json!({
        "t": "mount",
        "root": {"id": 1, "type": "label", "p": {"text": label}},
        "resources": {"fonts": [{"family": "Body", "srcs": srcs}]},
        "fonts": {"ui": "Body"}
    })
}

#[test]
fn fonts_mount_barrier() {
    let (mut s, _reg, shaper) = font_session();
    let plain = gfx::new_font(14.0, FontOpts::default());
    let before = shaper.lock().unwrap().shape(&plain, 2.0, "Hamburgefonstiv").width;

    let now = Instant::now();
    s.handle_message(&mount_with_fonts("hi", &["/fonts/var.ttf"]), now);
    assert!(
        s.ui().root.is_none(),
        "the tree went up before its fonts arrived"
    );

    pump_until(&mut s, |s| s.ui().root.is_some());
    let root = s.ui().root.unwrap();
    let lbl = s.ui().downcast::<Label>(root).expect("root must be Label");
    assert_eq!(lbl.text.as_ref(), "hi");

    let after = shaper.lock().unwrap().shape(&plain, 2.0, "Hamburgefonstiv").width;
    assert_ne!(
        after, before,
        "the mount's default family did not reach text that names none"
    );
}

#[test]
fn fonts_held_mount_order() {
    let (mut s, _reg, _shaper) = font_session();
    let now = Instant::now();
    s.handle_message(&mount_with_fonts("hi", &["/fonts/var.ttf"]), now);
    s.handle_message(
        &json!({"t":"patch","seq":2,"ops":[{"op":"set","id":1,"p":{"text":"patched"}}]}),
        now,
    );
    pump_until(&mut s, |s| s.ui().root.is_some());
    let root = s.ui().root.unwrap();
    let lbl = s.ui().downcast::<Label>(root).unwrap();
    assert_eq!(lbl.text.as_ref(), "patched");
    assert_eq!(s.session.last_seq, 2);
}

#[test]
fn fonts_failure_releases_barrier() {
    let (mut s, _reg, _shaper) = font_session();
    let now = Instant::now();
    s.handle_message(&mount_with_fonts("hi", &["/fonts/missing.ttf"]), now);
    pump_until(&mut s, |s| s.ui().root.is_some());
    assert_eq!(s.fonts_loading(), 0);
}

#[test]
fn fonts_barrier_timeout_releases_after_3s() {
    let reg = Registry::new();
    let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
    let gate_rx = Arc::new(Mutex::new(gate_rx));
    let mut s = UiSession::new(
        zero_measure_ui(),
        Config::default(),
        Hooks {
            fonts: Some(reg),
            fetch: Some(Arc::new(move |_| {
                let _ = gate_rx.lock().unwrap().recv_timeout(Duration::from_secs(2));
                Err("slow".into())
            })),
            ..Default::default()
        },
    );
    let now = Instant::now();
    s.handle_message(&mount_with_fonts("hi", &["/fonts/slow.ttf"]), now);
    assert!(s.ui().root.is_none());
    assert_eq!(s.next_deadline(), Some(now + FONT_WAIT));

    // Before 3s: still held.
    let _ = s.pump(now + FONT_WAIT - Duration::from_millis(1));
    assert!(s.ui().root.is_none());

    // At 3s: barrier releases.
    let dirty = s.pump(now + FONT_WAIT).unwrap();
    assert!(dirty);
    assert!(s.ui().root.is_some());
    let _ = gate_tx.send(());
}

#[test]
fn fonts_late_font_and_dedup() {
    let (mut s, _reg, _shaper) = font_session();
    let now = Instant::now();
    s.handle_message(
        &json!({"t":"mount","root":{"id":1,"type":"label","p":{"text":"hi","font":"Body"}}}),
        now,
    );
    let root = s.ui().root.unwrap();
    let font = s.ui().downcast::<Label>(root).unwrap().font.clone();
    let epoch = s.ui().measure_epoch();
    let before = s.ui().measure(&font, "Hamburgefonstiv").width;

    s.apply_patch_op(
        &json!({"op":"resource","fonts":[{"family":"Body","srcs":["/fonts/var.ttf"]}]}),
        now,
    );
    pump_until(&mut s, |s| s.ui().measure_epoch() != epoch);
    let after = s.ui().measure(&font, "Hamburgefonstiv").width;
    assert_ne!(after, before);

    // Repeated src must NOT start a second fetch.
    s.apply_patch_op(
        &json!({"op":"resource","fonts":[{"family":"Body","srcs":["/fonts/var.ttf"]}]}),
        now,
    );
    assert_eq!(s.fonts_loading(), 0);
}

#[test]
fn fonts_span_families() {
    let measured = Arc::new(Mutex::new(Vec::<String>::new()));
    let m = measured.clone();
    let mut ui = Ui::new();
    ui.measure = Some(Arc::new(move |f: &Font, s: &str| {
        m.lock().unwrap().push(f.family.to_string());
        Arc::new(Run {
            glyphs: Vec::new(),
            width: s.chars().count() as f32 * 7.0,
            ascent: 10.0,
            descent: 3.0,
        })
    }));
    let now = Instant::now();
    let mut s = UiSession::new(ui, Config::default(), Hooks::default());
    s.handle_message(
        &json!({
            "t": "mount",
            "root": {
                "id": 3,
                "type": "richtext",
                "p": {
                    "font": "Body",
                    "spans": [{"text": "one "}, {"text": "two", "font": "Code"}]
                }
            }
        }),
        now,
    );
    let w = s.widget_id(3).unwrap();
    let _ = s.ui_mut().intrinsic_size(w);
    let seen = measured.lock().unwrap();
    assert!(seen.iter().any(|f| f == "Body"), "missing Body in {seen:?}");
    assert!(seen.iter().any(|f| f == "Code"), "missing Code in {seen:?}");
}

// ===========================================================================
// Client hooks, dirty flag, wake callback, startup status, banner, requests,
// and all 27 widgets coverage

#[test]
fn client_pump_dirty_wake_and_startup_status() {
    let woken = Arc::new(AtomicUsize::new(0));
    let w1 = woken.clone();
    let wake = Arc::new(move || {
        w1.fetch_add(1, Ordering::Relaxed);
    });
    let (client, mut server) = channel_pair_with_wake(Some(wake.clone()), None);
    let mut s = UiSession::new(
        zero_measure_ui(),
        Config {
            url: "ws://example.com:8080/ws".into(),
            ..Default::default()
        },
        Hooks {
            title: "MyApp".into(),
            wake: Some(wake),
            ..Default::default()
        },
    );
    let now = Instant::now();
    s.start_connect_timer(now);
    s.attach(Box::new(client));

    // Before 2s: not dirty.
    assert!(!s.pump(now + Duration::from_secs(1)).unwrap());
    assert!(s.ui().root.is_none());

    // At 2s: startup status card appears and pump returns dirty=true.
    assert!(s.pump(now + START_WAIT).unwrap());
    assert!(s.ui().root.is_some());
    let _ = s.build_frame(800.0, 600.0);
    assert!(!s.dirty(), "build_frame clears dirty");

    // Server sends mount -> transport wake fires, pump returns dirty=true.
    let before_wake = woken.load(Ordering::Relaxed);
    server
        .send(br#"{"t":"mount","sid":"s1","root":{"id":1,"type":"panel"}}"#)
        .unwrap();
    assert!(woken.load(Ordering::Relaxed) > before_wake);
    assert!(s.pump(now + START_WAIT + Duration::from_millis(10)).unwrap());
    assert!(s.mounted());
    let _ = s.build_frame(800.0, 600.0);
    assert!(!s.pump(now + START_WAIT + Duration::from_millis(20)).unwrap());

    // Disconnect after mount -> reconnect banner shown.
    s.disconnected(now + Duration::from_secs(3));
    assert!(s.ui().banner.is_some());
    assert!(s.dirty());

    // Resume hides banner.
    let (client2, mut server2) = channel_pair();
    s.attach(Box::new(client2));
    server2.send(br#"{"t":"resume"}"#).unwrap();
    assert!(s.pump(now + Duration::from_secs(4)).unwrap());
    assert!(s.ui().banner.is_none());
}

#[test]
fn request_reply_unsupported_and_generation_guard() {
    let now = Instant::now();
    let (client, mut server) = channel_pair();
    let mut s = UiSession::new(zero_measure_ui(), Config::default(), Hooks::default());
    s.attach(Box::new(client));
    s.handle_message(&json!({"t":"mount","root":{"id":1,"type":"panel"}}), now);

    // Without a request hook, reply sends err="unsupported".
    s.apply_patch_op(
        &json!({"op":"request","req":{"id":9,"kind":"clipboard"}}),
        now,
    );
    let sent = drain_sent(&mut server);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["t"], "reply");
    assert_eq!(sent[0]["id"], 9);
    assert_eq!(sent[0]["err"], "unsupported");

    // With a request hook, reply delivers on pump and stale replies are dropped.
    let held_reply: Rc<RefCell<Option<crate::ReplyFn>>> = Rc::new(RefCell::new(None));
    let hr = held_reply.clone();
    let got_badge = Arc::new(AtomicBool::new(false));
    let gb = got_badge.clone();
    let (client, mut server) = channel_pair();
    let mut s = UiSession::new(
        zero_measure_ui(),
        Config::default(),
        Hooks {
            request: Some(Box::new(move |req, reply| {
                if req.kind == caution_wire::Request::Badge {
                    gb.store(true, Ordering::Relaxed);
                } else {
                    *hr.borrow_mut() = Some(reply);
                }
            })),
            ..Default::default()
        },
    );
    s.attach(Box::new(client));
    s.handle_message(
        &json!({"t":"mount","badge":"5","root":{"id":1,"type":"panel"}}),
        now,
    );
    assert!(got_badge.load(Ordering::Relaxed));

    s.apply_patch_op(
        &json!({"op":"request","req":{"id":10,"kind":"clipboard"}}),
        now,
    );
    held_reply.borrow_mut().take().unwrap()(json!("hello"), "");
    s.pump(now).unwrap();
    let sent = drain_sent(&mut server);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["value"], "hello");
}

#[test]
fn all_27_widgets_inflate_and_set_props_on_real_ui() {
    let now = Instant::now();
    let mut s = UiSession::new(zero_measure_ui(), Config::default(), Hooks::default());
    s.handle_message(
        &json!({
            "t": "mount",
            "root": {
                "id": 1,
                "type": "vstack",
                "p": {"padding": 8, "spacing": 6, "align": "center"},
                "kids": [
                    {"id": 2, "type": "panel", "p": {"bg": "$panel", "borderColor": "#112233", "borderWidth": 2, "radius": 6, "shadow": {"blur": 12, "dx": 1, "dy": 2}}},
                    {"id": 3, "type": "label", "p": {"text": "hello", "size": 16, "weight": 600, "italic": true, "mono": true, "font": "Mono", "color": "$accent", "selectable": true, "wrap": true}},
                    {"id": 4, "type": "richtext", "p": {"spans": [{"text": "rich"}], "size": 15, "selectable": true, "clickThrough": true, "singleLine": true}},
                    {"id": 5, "type": "button", "p": {"label": "ok", "primary": true, "default": true, "radius": 4, "icon": "x", "color": "$ink"}},
                    {"id": 6, "type": "checkbox", "p": {"label": "check", "checked": true}},
                    {"id": 7, "type": "textfield", "p": {"value": "abc", "placeholder": "p", "size": 14, "mono": true, "sensitive": true, "navKeys": true, "radius": 3}},
                    {"id": 8, "type": "textarea", "p": {"value": "line1", "rows": 5, "maxRows": 10, "enterSends": true}},
                    {"id": 9, "type": "hstack", "p": {"padding": 4, "spacing": 10}},
                    {"id": 10, "type": "dock", "p": {"padding": 2, "gap": 3}},
                    {"id": 11, "type": "flow", "p": {"padding": 2, "spacing": 4, "rowGap": 6, "align": "end"}},
                    {"id": 12, "type": "scroll", "p": {"insetBottom": 12, "stickBottom": true}},
                    {"id": 13, "type": "grid", "p": {"columns": [{"kind": "fixed", "px": 100}, {"kind": "fill", "weight": 2}], "colGap": 8, "rowGap": 4}},
                    {"id": 14, "type": "split", "p": {"axis": "v", "pos": 200, "pinEnd": true, "minA": 50, "minB": 60}},
                    {"id": 15, "type": "table", "p": {"columns": [{"key": "name", "title": "Name", "weight": 1}], "rowCount": 2, "rowHeight": 24, "sortKey": "name", "sortDir": "desc", "selected": 1, "rowKey": 0, "selectedKey": "k1"}},
                    {"id": 16, "type": "tree", "p": {"columns": [{"key": "n", "title": "N"}], "rowCount": 1}},
                    {"id": 17, "type": "select", "p": {"options": ["a", "b"], "selected": 1}},
                    {"id": 18, "type": "progress", "p": {"value": 0.75}},
                    {"id": 19, "type": "slider", "p": {"min": 10, "max": 20, "step": 2, "value": 14}},
                    {"id": 20, "type": "radio", "p": {"options": ["x", "y"], "selected": 0}},
                    {"id": 21, "type": "tabs", "p": {"options": ["t1", "t2"], "selected": 1}},
                    {"id": 22, "type": "dialog", "p": {"title": "Dlg", "cardWidth": 500, "cardHeight": 300}},
                    {"id": 23, "type": "image", "p": {"src": "/img.png", "fit": "cover", "radius": 8, "alt": "pic"}},
                    {"id": 24, "type": "shader", "p": {"frag": "main()", "uniforms": {"u_x": 1.5}, "animate": true}},
                    {"id": 25, "type": "glass", "p": {"hoverFill": "#ffffff20"}},
                    {"id": 26, "type": "veil", "p": {"on": ["dismiss"]}},
                    {"id": 27, "type": "termgrid", "p": {"size": 13, "font": "JetBrains", "pad": 4, "fg": "#eeeeee", "bg": "#111111", "cursor": {"x": 2, "y": 1, "w": 1, "v": true, "blink": true, "shape": "block"}, "line:0": [{"x": 0, "t": "hi", "w": 2, "bo": true}]}}
                ]
            }
        }),
        now,
    );

    // Spot check concrete types and decoded props across the tree.
    assert!(s.ui().downcast::<Panel>(s.widget_id(2).unwrap()).unwrap().drop_shadow.is_some());
    let lbl = s.ui().downcast::<Label>(s.widget_id(3).unwrap()).unwrap();
    assert_eq!(lbl.font.size, 16.0);
    assert_eq!(lbl.font.weight, 600);
    assert!(lbl.font.italic && lbl.font.mono);
    assert_eq!(lbl.font.family.as_ref(), "Mono");
    assert_eq!(s.ui().downcast::<Button>(s.widget_id(5).unwrap()).unwrap().radius, Some(4.0));
    assert!(s.ui().downcast::<Checkbox>(s.widget_id(6).unwrap()).unwrap().checked);
    assert_eq!(s.ui().downcast::<Grid>(s.widget_id(13).unwrap()).unwrap().columns.len(), 2);
    assert_eq!(s.ui().downcast::<SplitView>(s.widget_id(14).unwrap()).unwrap().axis, Axis::V);
    assert!(s.ui().core(s.widget_id(12).unwrap()).unwrap().clips);
    assert!(s.ui().core(s.widget_id(15).unwrap()).unwrap().clips);
    assert!(s.ui().downcast::<TableView>(s.widget_id(16).unwrap()).unwrap().tree);
    assert_eq!(s.ui().downcast::<Select>(s.widget_id(17).unwrap()).unwrap().selected, 1);
    assert_eq!(s.ui().downcast::<Progress>(s.widget_id(18).unwrap()).unwrap().value, 0.75);
    assert_eq!(s.ui().downcast::<Slider>(s.widget_id(19).unwrap()).unwrap().value, 14.0);
    assert_eq!(s.ui().downcast::<RadioGroup>(s.widget_id(20).unwrap()).unwrap().options.len(), 2);
    assert_eq!(s.ui().downcast::<Tabs>(s.widget_id(21).unwrap()).unwrap().selected, 1);
    assert_eq!(s.ui().downcast::<Dialog>(s.widget_id(22).unwrap()).unwrap().card_w, 500.0);
    assert_eq!(s.ui().downcast::<ImageView>(s.widget_id(23).unwrap()).unwrap().src.as_ref(), "/img.png");
    assert_eq!(s.ui().downcast::<ShaderPane>(s.widget_id(24).unwrap()).unwrap().frag.as_ref(), "main()");
    let tg = s.ui().downcast::<TermGrid>(s.widget_id(27).unwrap()).unwrap();
    assert_eq!(tg.caret.x, 2);
    assert_eq!(tg.line(0).len(), 1);
    assert_eq!(tg.line(0)[0].text.as_ref(), "hi");

    // Apply rows op to real TableView.
    s.apply_patch_op(
        &json!({
            "op": "rows",
            "id": 15,
            "start": 0,
            "reset": true,
            "rows": [["Alice"], ["Bob"]],
            "meta": [{"key": "a", "d": 0, "k": false, "x": false}]
        }),
        now,
    );

    // Building a frame over all 27 widgets succeeds cleanly without panicking.
    let dl = s.build_frame(1024.0, 768.0);
    assert!(!dl.cmds.is_empty());
}

#[test]
fn platform_ops_notice_keys_and_data_uri_font() {
    let now = Instant::now();
    let (client, mut server) = channel_pair();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let (l1, l2, l3, l4, l5) = (log.clone(), log.clone(), log.clone(), log.clone(), log.clone());
    let reg = Registry::new();

    let mut ui = zero_measure_ui();
    ui.write_clipboard = Some(Box::new(move |t| l1.borrow_mut().push(format!("clip:{t}"))));
    ui.save_file = Some(Box::new(move |n, b| {
        l2.borrow_mut().push(format!("save:{n}:{}", b.len()))
    }));

    let mut s = UiSession::new(
        ui,
        Config::default(),
        Hooks {
            title: "Test".into(),
            window: Some(Box::new(move |w| l3.borrow_mut().push(format!("win:{}", w.as_str())))),
            set_title: Some(Box::new(move |t| l4.borrow_mut().push(format!("title:{t}")))),
            set_cookie: Some(Box::new(move |c| l5.borrow_mut().push(format!("cookie:{c}")))),
            fonts: Some(reg.clone()),
            ..Default::default()
        },
    );
    s.attach(Box::new(client));

    // Data URI font loads inline without needing Hooks::fetch.
    let data_uri = format!(
        "data:font/ttf;base64,{}",
        STANDARD.encode(read_estedad_vf())
    );
    s.handle_message(
        &json!({
            "t": "mount",
            "title": "Init",
            "closeIntercept": true,
            "cookies": ["a=1"],
            "keys": [{"id": 77, "key": "cmd+k"}],
            "resources": {"fonts": [{"family": "InlineFont", "srcs": [data_uri]}]},
            "fonts": {"ui": "InlineFont"},
            "root": {"id": 1, "type": "panel"}
        }),
        now,
    );
    assert!(s.ui().root.is_none(), "data URI font still holds until pumped");
    assert!(s.pump(now).unwrap());
    assert!(s.ui().root.is_some());
    assert!(reg.has_family("InlineFont"));

    // Platform patch ops.
    s.apply_patch_op(&json!({"op":"clipboard","text":"copied"}), now);
    s.apply_patch_op(
        &json!({"op":"save","name":"f.bin","data":STANDARD.encode(b"xyz")}),
        now,
    );
    s.apply_patch_op(&json!({"op":"title","title":"Next"}), now);
    s.apply_patch_op(&json!({"op":"cookie","cookie":"b=2"}), now);
    s.apply_patch_op(&json!({"op":"window","value":"hide"}), now);

    assert_eq!(
        *log.borrow(),
        vec![
            "win:intercept-close",
            "title:Init",
            "cookie:a=1",
            "clip:copied",
            "save:f.bin:3",
            "title:Next",
            "cookie:b=2",
            "win:hide",
        ]
    );

    // Global key combo fires key event.
    assert!(s.key_down(
        &Key {
            name: "k".into(),
            meta: true,
            ..Default::default()
        },
        now
    ));
    let sent = drain_sent(&mut server);
    assert!(sent.iter().any(|m| m["ev"] == "key" && m["value"] == 77));

    // Notice banner displays for 4s then restores previous banner.
    s.show_banner("prev");
    let prev = s.ui().banner;
    s.notice("temp", now);
    assert_ne!(s.ui().banner, prev);
    s.pump(now + Duration::from_secs(3)).unwrap();
    assert_ne!(s.ui().banner, prev);
    s.pump(now + Duration::from_secs(4)).unwrap();
    assert_eq!(s.ui().banner, prev);
}
