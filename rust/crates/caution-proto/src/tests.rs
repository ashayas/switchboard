use super::*;
use serde_json::json;
use std::time::{Duration, Instant};
#[test]
fn move_cycle_and_clamp() {
    let mut s = Session::new(Config::default());
    let now = Instant::now();
    s.handle(
        &json!({"t":"mount","root":{"id":1,"kids":[{"id":2},{"id":3}]}}),
        now,
        &mut |_| {},
    );
    s.handle(
        &json!({"t":"patch","ops":[{"op":"move","id":2,"parent":1,"index":99}]}),
        now,
        &mut |_| {},
    );
    assert_eq!(s.store.by_id[&1].kids, vec![3, 2]);
    s.handle(
        &json!({"t":"patch","ops":[{"op":"move","id":1,"parent":2}]}),
        now,
        &mut |_| {},
    );
    assert_eq!(s.store.by_id[&1].parent, None);
}
#[test]
fn debounce_flushes_before_immediate_event() {
    let (a, mut b) = channel_pair();
    let mut s = Session::new(Config::default());
    s.attach(Box::new(a));
    let now = Instant::now();
    s.debounce(1, "input", json!("old"), Duration::from_secs(1), now);
    s.debounce(1, "input", json!("new"), Duration::from_secs(1), now);
    s.event(1, "submit", json!(true)).unwrap();
    let first: serde_json::Value = serde_json::from_slice(&b.receive().unwrap().unwrap()).unwrap();
    assert_eq!(first["value"], "new");
    let second: serde_json::Value = serde_json::from_slice(&b.receive().unwrap().unwrap()).unwrap();
    assert_eq!(second["ev"], "submit");
    assert!(b.receive().unwrap().is_none());
}
#[test]
fn resume_and_denial() {
    let mut s = Session::new(Config {
        url: "ws://localhost/ws?seq=999".into(),
        ..Default::default()
    });
    let now = Instant::now();
    s.handle(
        &json!({"t":"mount","sid":"a & b","seq":7,"root":{"id":1}}),
        now,
        &mut |_| {},
    );
    let url = url::Url::parse(&s.connect_url().unwrap()).unwrap();
    assert_eq!(url.query_pairs().find(|(k, _)| k == "seq").unwrap().1, "7");
    assert_eq!(
        url.query_pairs().find(|(k, _)| k == "resume").unwrap().1,
        "a & b"
    );
    s.handle(&json!({"t":"denied"}), now, &mut |_| {});
    s.disconnected(now);
    assert!(s.reconnect_at.is_none());
    assert!(!s.mounted);
}
#[test]
fn stale_request_and_idle() {
    let (a, _b) = channel_pair();
    let mut s = Session::new(Config::default());
    s.attach(Box::new(a));
    let generation = s.request_generation();
    let (a, mut b) = channel_pair();
    s.attach(Box::new(a));
    s.reply(generation, 1, json!(true), "").unwrap();
    assert!(b.receive().unwrap().is_none());
    let now = Instant::now();
    s.set_idle(10, now);
    s.pump(now + Duration::from_millis(10), &mut |_| {})
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&b.receive().unwrap().unwrap()).unwrap();
    assert_eq!(v["value"], true);
    s.note_input(now + Duration::from_millis(11));
    let v: serde_json::Value = serde_json::from_slice(&b.receive().unwrap().unwrap()).unwrap();
    assert_eq!(v["value"], false);
}
#[test]
fn viewport_and_url_policy() {
    assert_eq!(viewport(300, 20, 25.5), (300, 0));
    assert_eq!(viewport(300, 100, 24.5), (300, 75));
    assert!(openable_url("mailto:a@example.com"));
    assert!(!openable_url("file:///etc/passwd"));
    assert!(!openable_url("javascript:alert(1)"));
}
#[test]
fn channel_close_drains_then_eof() {
    let (mut a, mut b) = channel_pair();
    a.send(b"hello").unwrap();
    a.close().unwrap();
    assert_eq!(b.receive().unwrap().unwrap(), b"hello");
    assert!(b.receive().is_err());
}

#[test]
fn file_transfer_cap_and_binary_chunks() {
    let (a, mut b) = channel_pair();
    let mut s = Session::new(Config::default());
    s.attach(Box::new(a));
    let files = [DropFile {
        name: "a.bin".into(),
        mime_type: "application/octet-stream".into(),
        data: vec![0, 255, 1],
    }];
    assert!(s.note_file_drop(&files, 1., 2.).is_err());
    assert!(b.receive().unwrap().is_none());
    s.file_cap = 3;
    s.note_file_drop(&files, 1., 2.).unwrap();
    let mut messages = vec![];
    while let Some(data) = b.receive().unwrap() {
        messages.push(serde_json::from_slice::<serde_json::Value>(&data).unwrap());
    }
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0]["value"]["files"][0]["size"], 3);
    assert_eq!(messages[1]["value"]["b"], "AP8B");
    assert_eq!(messages[2]["value"]["p"], "end");
}
#[test]
fn terminal_rows_and_subscriptions() {
    let props =
        json!({"on":["term-input"],"line:2":[{"x":3,"t":"λ","w":1,"bo":true}],"line:no":[]});
    let p = props.as_object().unwrap();
    assert!(inflate::subscribed(p, "term-input"));
    assert!(!inflate::subscribed(p, "term-focus"));
    let rows = termgrid::decode_lines(p);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[&2][0].text, "λ");
    assert!(rows[&2][0].bold);
}

#[test]
fn viewport_menu_and_dpr_debounce() {
    let (a, mut b) = channel_pair();
    let mut s = Session::new(Config {
        viewport: Some((800, 600)),
        ..Default::default()
    });
    s.attach(Box::new(a));
    let now = Instant::now();
    s.note_bar(24., now);
    s.pump(now + Duration::from_millis(249), &mut |_| {})
        .unwrap();
    assert!(b.receive().unwrap().is_none());
    s.pump(now + Duration::from_millis(250), &mut |_| {})
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&b.receive().unwrap().unwrap()).unwrap();
    assert_eq!(v["value"], json!({"w":800,"h":576}));
    s.note_bar(0., now + Duration::from_millis(300));
    s.note_dpr(2., now + Duration::from_millis(310));
    s.pump(now + Duration::from_millis(560), &mut |_| {})
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&b.receive().unwrap().unwrap()).unwrap();
    assert_eq!(v["value"], json!({"w":800,"h":600,"dpr":2.}));
    assert!(b.receive().unwrap().is_none());
}
#[test]
fn debounce_quiet_and_ui_event_delivery() {
    let (a, mut b) = channel_pair();
    let mut s = Session::new(Config::default());
    s.attach(Box::new(a));
    let now = Instant::now();
    for value in ["a", "ab"] {
        s.ui_event(
            crate::builder::UiEvent {
                id: 1,
                event: "input".into(),
                value: json!(value),
                delivery: crate::builder::Delivery::Debounce(Duration::from_millis(50)),
            },
            now,
        )
        .unwrap();
    }
    s.pump(now + Duration::from_millis(50), &mut |_| {})
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&b.receive().unwrap().unwrap()).unwrap();
    assert_eq!(v["value"], "ab");
    assert!(b.receive().unwrap().is_none());
}
