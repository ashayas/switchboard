//! Ports of session_test.go, status_test.go, auth_test.go, client_test.go,
//! filedrop_test.go, and assets_test.go over real WebSocket/HTTP connections.

use base64::Engine as _;
use caution::*;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};

struct TestClient {
    ws: WebSocket<TcpStream>,
    url: String,
    addr: SocketAddr,
}

fn dial_opts(mount: impl Fn(&Session) -> Node + Send + Sync + 'static, opts: Options) -> TestClient {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        let _ = serve_listener(l, mount, opts);
    });
    let url = format!("ws://{addr}/ws?vw=800&vh=600");
    TestClient { ws: connect(&url), url, addr }
}

fn dial_handler(mount: impl Fn(&Session) -> Node + Send + Sync + 'static, opts: Options) -> TestClient {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let h = handler(mount, opts);
    std::thread::spawn(move || {
        let _ = serve_handler(l, h);
    });
    let url = format!("ws://{addr}/ws?vw=800&vh=600");
    TestClient { ws: connect(&url), url, addr }
}

fn dial(mount: impl Fn(&Session) -> Node + Send + Sync + 'static) -> TestClient {
    dial_opts(mount, Options::default())
}

fn connect(url: &str) -> WebSocket<TcpStream> {
    let host = url.trim_start_matches("ws://").split('/').next().unwrap();
    let s = TcpStream::connect(host).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    tungstenite::client(url, s).unwrap().0
}

impl TestClient {
    fn redial(&mut self, sid: &str, seq: i64) {
        let _ = self.ws.close(None);
        let _ = self.ws.flush();
        self.ws = connect(&format!("{}&resume={}&seq={}", self.url, sid, seq));
    }
    fn read_raw(&mut self) -> String {
        loop {
            match self.ws.read().expect("read") {
                Message::Text(t) => return t.to_string(),
                _ => continue,
            }
        }
    }
    fn read(&mut self) -> Value {
        serde_json::from_str(&self.read_raw()).unwrap()
    }
    fn send(&mut self, v: Value) {
        self.ws.send(Message::text(v.to_string())).unwrap();
    }
    fn event(&mut self, id: i64, ev: &str, seq: i64) {
        self.send(json!({"t": "ev", "id": id, "ev": ev, "seq": seq}));
    }
    fn event_value(&mut self, id: i64, ev: &str, value: Value, seq: i64) {
        self.send(json!({"t": "ev", "id": id, "ev": ev, "value": value, "seq": seq}));
    }
    fn reply(&mut self, id: i64, value: Value) {
        self.send(json!({"t": "reply", "id": id, "value": value}));
    }
    fn drop_start(&mut self, x: f64, y: f64, files: &[File]) {
        let specs: Vec<Value> = files
            .iter()
            .map(|f| json!({"name": f.name, "type": f.type_, "size": f.data.len()}))
            .collect();
        self.event_value(0, "filedrop", json!({"p": "start", "x": x, "y": y, "files": specs}), 0);
    }
    fn drop_data(&mut self, i: usize, data: &[u8]) {
        let b = base64::engine::general_purpose::STANDARD.encode(data);
        self.event_value(0, "filedrop", json!({"p": "data", "f": i, "b": b}), 0);
    }
    fn drop_end(&mut self) {
        self.event_value(0, "filedrop", json!({"p": "end"}), 0);
    }
    fn expect_closed(&mut self) {
        loop {
            match self.ws.read() {
                Ok(Message::Close(_)) | Err(_) => return,
                Ok(Message::Ping(_)) | Ok(Message::Pong(_)) => continue,
                Ok(other) => panic!("expected server to close socket, got {other:?}"),
            }
        }
    }
    fn http_get(&self, path: &str) -> (String, Vec<u8>) {
        let mut s = TcpStream::connect(self.addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let req = format!("GET {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", self.addr);
        s.write_all(req.as_bytes()).unwrap();
        let mut resp = Vec::new();
        s.read_to_end(&mut resp).unwrap();
        let sep = resp.windows(4).position(|w| w == b"\r\n\r\n").expect("HTTP separator");
        (String::from_utf8_lossy(&resp[..sep]).into_owned(), resp[sep + 4..].to_vec())
    }
}

fn request_ids(m: &Value) -> Vec<i64> {
    m["ops"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|o| o["op"] == "request")
        .filter_map(|o| o["req"]["id"].as_i64())
        .collect()
}

fn set_keys(p: &Value) -> Vec<String> {
    let mut keys = Vec::new();
    for o in p["ops"].as_array().cloned().unwrap_or_default() {
        if let Some(props) = o["p"].as_object() {
            for k in props.keys() {
                keys.push(k.clone());
            }
        }
    }
    keys.sort();
    keys
}

fn wait_disconnected(sess: &SessionHandle) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if !on_session(sess, |s| s.is_connected()) {
            return;
        }
        assert!(Instant::now() < deadline, "server never saw disconnect");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn seq_of(m: &Value) -> i64 {
    m["seq"].as_i64().expect("message has no seq")
}
fn kid_ids(m: &Value) -> Vec<i64> {
    m["root"]["kids"].as_array().unwrap().iter().map(|k| k["id"].as_i64().unwrap()).collect()
}
fn expect_fire(rx: &Receiver<String>, want: &str) {
    let got = rx.recv_timeout(Duration::from_secs(2)).unwrap_or_else(|_| panic!("timed out waiting for {want}"));
    assert_eq!(got, want);
}
fn expect_quiet(rx: &Receiver<String>) {
    if let Ok(got) = rx.recv_timeout(Duration::from_millis(150)) {
        panic!("unexpected handler fire {got:?}");
    }
}
fn fire(tx: &Sender<String>, s: &str) -> impl Fn() + 'static {
    let (tx, s) = (tx.clone(), s.to_string());
    move || {
        let _ = tx.send(s.clone());
    }
}
/// Runs `f` on the session thread and waits for it.
fn on_session<R: Send + 'static>(h: &SessionHandle, f: impl FnOnce(&Session) -> R + Send + 'static) -> R {
    let (tx, rx) = channel();
    h.update(move |s| {
        let _ = tx.send(f(s));
    });
    rx.recv_timeout(Duration::from_secs(2)).expect("update never ran")
}

#[test]
fn click() {
    let (tx, rx) = channel();
    let mut tc = dial(move |_| panel().kids([button("go").on_click(fire(&tx, "go"))]));
    let m = tc.read();
    tc.event(kid_ids(&m)[0], "click", seq_of(&m));
    expect_fire(&rx, "go");
}

#[test]
fn mount_message_bytes() {
    let mut tc = dial(|s| {
        s.set_title("t<1>");
        panel().kids([label("x").w(10.0).weight(600)])
    });
    let raw = tc.read_raw();
    let m: Value = serde_json::from_str(&raw).unwrap();
    let want = format!(
        r#"{{"bundle":"{}","fileCap":33554432,"root":{{"id":1,"type":"panel","kids":[{{"id":2,"type":"label","p":{{"text":"x","weight":600,"width":10}}}}]}},"seq":1,"sid":"{}","t":"mount","title":"t\u003c1\u003e"}}
"#,
        m["bundle"].as_str().unwrap(),
        m["sid"].as_str().unwrap()
    );
    assert_eq!(raw, want);
}

#[test]
fn click_removed() {
    let (tx, rx) = channel();
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        panel().kids([button("doomed").on_click(fire(&tx, "doomed")), button("safe").on_click(fire(&tx, "safe"))])
    });
    let m = tc.read();
    let ids = kid_ids(&m);
    let sess = srx.recv().unwrap();
    on_session(&sess, |s| s.root().unwrap().children()[0].remove());
    tc.event(ids[0], "click", seq_of(&m));
    let patch = tc.read();
    tc.event(ids[1], "click", seq_of(&patch));
    expect_fire(&rx, "safe");
    expect_quiet(&rx);
}

#[test]
fn resume_ack() {
    let (tx, rx) = channel();
    let mut tc = dial(move |_| panel().kids([button("go").on_click(fire(&tx, "go"))]));
    let m = tc.read();
    let (sid, seq, id) = (m["sid"].as_str().unwrap().to_string(), seq_of(&m), kid_ids(&m)[0]);
    tc.redial(&sid, seq);
    let ack = tc.read();
    assert_eq!(ack["t"], "resume");
    assert_eq!(seq_of(&ack), seq);
    tc.event(id, "click", seq);
    expect_fire(&rx, "go");
}

#[test]
fn resume_remount() {
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        panel().kids([label("a")])
    });
    let m = tc.read();
    let (sid, seq) = (m["sid"].as_str().unwrap().to_string(), seq_of(&m));
    let sess = srx.recv().unwrap();
    let _ = tc.ws.close(None);
    let _ = tc.ws.flush();
    on_session(&sess, |s| {
        s.root().unwrap().children()[0].set_text("b");
    });
    tc.redial(&sid, seq);
    let m2 = tc.read();
    assert_eq!(m2["t"], "mount");
    assert!(seq_of(&m2) > seq);
}

#[test]
fn keyed_row_select() {
    let (tx, rx) = channel();
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        let tx = tx.clone();
        let t = table([Col::new("id", "ID")], 100).row_key(0).on_row_select_key(move |key, row| {
            let _ = tx.send(format!("{key}@{row}"));
        });
        panel().kids([t])
    });
    let m = tc.read();
    tc.event_value(kid_ids(&m)[0], "row-select", json!({"row": 14, "key": "E00015"}), seq_of(&m));
    expect_fire(&rx, "E00015@14");
    let sess = srx.recv().unwrap();
    let k = on_session(&sess, |s| s.root().unwrap().children()[0].prop_str("selectedKey"));
    assert_eq!(k.as_deref(), Some("E00015"));
}

#[test]
fn click_remount() {
    let (tx, rx) = channel();
    let (stx, srx) = channel();
    let tx2 = tx.clone();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        panel().kids([button("refresh").on_click(fire(&tx, "refresh"))])
    });
    let m = tc.read();
    let (old_id, old_seq) = (kid_ids(&m)[0], seq_of(&m));
    let sess = srx.recv().unwrap();
    on_session(&sess, move |s| s.set_root(panel().kids([button("delete everything").on_click(fire(&tx2, "delete"))])));
    let m2 = tc.read();
    let (new_id, new_seq) = (kid_ids(&m2)[0], seq_of(&m2));
    assert_eq!(new_id, old_id, "premise: the remount recycles the id");
    tc.event(new_id, "click", old_seq);
    tc.event(new_id, "click", new_seq);
    expect_fire(&rx, "delete");
    expect_quiet(&rx);
}

#[test]
fn tree_toggle() {
    let mut tc = dial(|_| {
        let items = vec![
            TreeItem { key: "a".into(), cells: vec!["a".into()], kids: vec![TreeItem { key: "a1".into(), cells: vec!["a1".into()], kids: vec![] }] },
            TreeItem { key: "b".into(), cells: vec!["b".into()], kids: vec![] },
        ];
        panel().kids([tree([Col::new("n", "N")], items)])
    });
    let m = tc.read();
    let id = kid_ids(&m)[0];
    tc.event_value(id, "visible-range", json!({"start": 0, "end": 9}), seq_of(&m));
    let rows = tc.read();
    tc.event_value(id, "toggle", json!({"row": 0, "key": "a"}), seq_of(&rows));
    let patch = tc.read();
    let ops = patch["ops"].as_array().unwrap();
    let saw_count = ops.iter().any(|o| o["op"] == "set" && o["p"]["rowCount"] == 3);
    let r = ops.iter().find(|o| o["op"] == "rows").expect("rows op");
    let meta = r["meta"].as_array().unwrap();
    assert_eq!(meta.len(), 3);
    assert!(meta[0]["key"] == "a" && meta[0]["x"] == true && meta[1]["key"] == "a1" && meta[1]["d"] == 1);
    assert!(saw_count, "{patch}");
}

#[test]
fn cell_activate() {
    let (tx, rx) = channel();
    let mut tc = dial(move |_| {
        let tx = tx.clone();
        let t = table([Col::new("name", "").weight(1.0), Col::new("ok", "").kind(ColKind::Checkbox).width(60.0)], 3)
            .on_cell_activate(move |row, _, col, value| {
                let _ = tx.send(format!("{row}/{col}/{value}"));
            });
        panel().kids([t])
    });
    let m = tc.read();
    tc.event_value(kid_ids(&m)[0], "cell-activate", json!({"row": 2, "key": "", "col": "ok", "value": "true"}), seq_of(&m));
    expect_fire(&rx, "2/ok/true");
}

#[test]
fn preload_and_metrics_mount() {
    let mut tc = dial(|s| {
        s.preload(["/warm.png", "/hot.png"]);
        s.set_metrics([("radius.control", 0.0), ("row.height", 24.0)]);
        panel()
    });
    let m = tc.read();
    assert_eq!(m["t"], "mount");
    assert_eq!(m["resources"]["images"], json!(["/warm.png", "/hot.png"]));
    assert_eq!(m["metrics"], json!({"radius.control": 0, "row.height": 24}));
}

#[test]
fn update_from_other_thread_flushes_patch() {
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        let l = label("0");
        let pinned = s.pin(l.clone());
        std::thread::spawn(move || pinned.update(|l| {
            l.set_text("1");
        }));
        panel().kids([l])
    });
    let _m = tc.read();
    let p = tc.read();
    assert_eq!(p["t"], "patch");
    assert_eq!(p["ops"][0], json!({"id": 2, "op": "set", "p": {"text": "1"}}));
    let h: SessionHandle = srx.recv().unwrap();
    assert_eq!(h.viewport(), (800.0, 600.0));
    h.close();
    assert!(h.done().wait_timeout(Duration::from_secs(2)));
}

#[test]
fn authorize_denies() {
    let opts = Options::default().authorize_with(|r| match r.query("token").as_deref() {
        Some("ok") => Ok(json!("owner")),
        _ => Err("no token".into()),
    });
    let mut tc = dial_opts(|_| panel(), opts);
    assert_eq!(tc.read(), json!({"t": "denied"}));
    tc.expect_closed();
}

// ---- status_test.go ------------------------------------------------------------------------

#[test]
fn status_pick() {
    let (tx, rx) = channel();
    let mut tc = dial(move |s| {
        s.set_status_item(Some(StatusItem {
            title: "CPU 12%".into(),
            items: vec![MenuItem { title: "load 1.00".into(), ..Default::default() }, MenuItem::sep(), MenuItem::new("Open", fire(&tx, "open"))],
            ..Default::default()
        }));
        panel()
    });
    let m = tc.read();
    assert_eq!(m["status"]["title"], "CPU 12%");
    let items = m["status"]["items"].as_array().unwrap();
    assert!(items[0].get("id").is_none());
    let id = items[2]["id"].clone();
    tc.event_value(0, "status", id, seq_of(&m));
    expect_fire(&rx, "open");
}

#[test]
fn close_intercept() {
    let mut tc = dial(|s| {
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let s2 = s.clone();
        s.on_close_request(move || {
            calls.set(calls.get() + 1);
            if calls.get() < 2 {
                return false;
            }
            s2.set_title("second close");
            true
        });
        panel()
    });
    let m = tc.read();
    assert_eq!(m["closeIntercept"], true);
    let seq = seq_of(&m);
    tc.event(0, "close", seq);
    tc.event(0, "close", seq);
    let mut saw_second = false;
    loop {
        let p = tc.read();
        for op in p["ops"].as_array().cloned().unwrap_or_default() {
            if op["op"] == "title" && op["title"] == "second close" {
                saw_second = true;
            }
            if op["op"] == "window" && op["value"] == "quit" {
                assert!(saw_second, "the refused close sent quit");
                return;
            }
        }
    }
}

// ---- remaining session_test.go -------------------------------------------------------------

#[test]
fn root_remount() {
    let (tx, rx) = channel();
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        panel().kids([button("towel").on_click(fire(&tx, "towel"))])
    });
    tc.read();
    let sess = srx.recv().unwrap();
    on_session(&sess, |s| {
        let towel = s.root().unwrap();
        s.set_root(panel().kids([label("Don't panic")]));
        s.set_root(towel.clone());
        for _ in 0..4 {
            towel.add(label("Mostly harmless")).remove();
        }
    });
    let _m1 = tc.read();
    let m2 = tc.read();
    let button_id = kid_ids(&m2)[0];
    let patch = tc.read();
    let seq = seq_of(&patch);
    tc.event(button_id, "click", seq);
    expect_fire(&rx, "towel");
}

#[test]
fn glass_pick() {
    let (tx, rx) = channel();
    let mut tc = dial(move |_| {
        let inner = label("hit me");
        let inner2 = inner.clone();
        let tx1 = tx.clone();
        let tx2 = tx.clone();
        let g = glass()
            .on_pick(move |x, y, target| {
                let name = match target {
                    Some(t) if t == inner2 => "inner".to_string(),
                    Some(t) => t.node_type().as_str().to_string(),
                    None => "nil".to_string(),
                };
                let _ = tx1.send(format!("pick {x},{y} {name}"));
            })
            .on_drop(move |x, y| {
                let _ = tx2.send(format!("drop {x},{y}"));
            });
        panel().kids([inner, g])
    });
    let m = tc.read();
    let ids = kid_ids(&m);
    let (inner_id, glass_id) = (ids[0], ids[1]);
    tc.event_value(glass_id, "pick", json!({"x": 42.0, "y": 17.0, "target": inner_id}), seq_of(&m));
    expect_fire(&rx, "pick 42,17 inner");
    tc.event_value(glass_id, "drop", json!({"x": 60.0, "y": 20.0}), seq_of(&m));
    expect_fire(&rx, "drop 60,20");
}

#[test]
fn glass_unknown() {
    let (tx, rx) = channel();
    let mut tc = dial(move |_| {
        let tx = tx.clone();
        panel().kids([glass().on_pick(move |_, _, target| {
            let name = match target {
                None => "nil".to_string(),
                Some(t) => t.node_type().as_str().to_string(),
            };
            let _ = tx.send(name);
        })])
    });
    let m = tc.read();
    tc.event_value(kid_ids(&m)[0], "pick", json!({"x": 1.0, "y": 2.0, "target": 9999}), seq_of(&m));
    expect_fire(&rx, "nil");
}

#[test]
fn aux() {
    let (tx, rx) = channel();
    let mut tc = dial(move |s| {
        let tx1 = tx.clone();
        s.on_aux(move |b| {
            let _ = tx1.send(format!("aux{b}"));
        });
        panel().kids([button("go").on_click(fire(&tx, "go"))])
    });
    let m = tc.read();
    let seq = seq_of(&m);
    tc.event_value(0, "aux", json!(4), seq);
    expect_fire(&rx, "aux4");
    tc.event_value(0, "aux", json!(5), seq);
    expect_fire(&rx, "aux5");
}

#[test]
fn aux_unhandled() {
    let (tx, rx) = channel();
    let mut tc = dial(move |_| panel().kids([button("go").on_click(fire(&tx, "go"))]));
    let m = tc.read();
    let seq = seq_of(&m);
    tc.event_value(0, "aux", json!(4), seq);
    expect_quiet(&rx);
    tc.event(kid_ids(&m)[0], "click", seq);
    expect_fire(&rx, "go");
}

#[test]
fn fullscreen() {
    let (tx, rx) = channel();
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        let tx1 = tx.clone();
        s.on_fullscreen(move |on| {
            let _ = tx1.send(format!("fullscreen={on}"));
        });
        panel().kids([button("go").on_click(fire(&tx, "go"))])
    });
    let m = tc.read();
    let seq = seq_of(&m);
    let sess = srx.recv().unwrap();
    tc.event_value(0, "fullscreen", json!(true), seq);
    expect_fire(&rx, "fullscreen=true");
    tc.event_value(0, "fullscreen", json!(false), seq);
    expect_fire(&rx, "fullscreen=false");
    assert!(!on_session(&sess, |s| s.fullscreen()));
}

#[test]
fn sound_preload() {
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        s.preload_sounds(["/ding.wav"]);
        panel()
    });
    let m = tc.read();
    assert_eq!(m["resources"]["sounds"], json!(["/ding.wav"]));
    assert!(m["resources"].get("images").is_none());

    let sess = srx.recv().unwrap();
    on_session(&sess, |s| s.preload_sounds(["/ding.wav", "/pop.wav"]));
    let p = tc.read();
    let ops = p["ops"].as_array().unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0], json!({"op": "resource", "sounds": ["/pop.wav"]}));
}

#[test]
fn play() {
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        s.play("/too-early.wav");
        panel().kids([label("x")])
    });
    let m = tc.read();
    assert!(m.get("play").is_none());

    let sess = srx.recv().unwrap();
    on_session(&sess, |s| s.play("/ding.wav"));
    let p = tc.read();
    let ops = p["ops"].as_array().unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0], json!({"op": "play", "src": "/ding.wav"}));
}

#[test]
fn sound_table() {
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        s.set_sounds([("press", "/click.wav")]);
        panel().kids([button("go").sound("none")])
    });
    let m = tc.read();
    assert_eq!(m["sounds"]["press"], "/click.wav");
    assert_eq!(m["root"]["kids"][0]["p"]["sound"], "none");

    let sess = srx.recv().unwrap();
    on_session(&sess, |s| s.set_sounds([("press", "/other.wav"), ("toggle", "/t.wav")]));
    let p = tc.read();
    let ops = p["ops"].as_array().unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0]["op"], "sounds");
    assert_eq!(ops[0]["tokens"]["press"], "/other.wav");
    assert_eq!(ops[0]["tokens"]["toggle"], "/t.wav");
}

#[test]
fn loops() {
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        s.loop_("/alarm.wav");
        s.loop_("/alarm.wav");
        panel()
    });
    let m = tc.read();
    assert_eq!(m["loops"], json!(["/alarm.wav"]));

    let sess = srx.recv().unwrap();
    on_session(&sess, |s| {
        s.loop_("/alarm.wav");
        s.loop_("/hum.wav");
    });
    let p = tc.read();
    let ops = p["ops"].as_array().unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0], json!({"op": "play", "src": "/hum.wav", "loop": true}));

    on_session(&sess, |s| s.stop("/alarm.wav"));
    let p = tc.read();
    assert_eq!(p["ops"][0], json!({"op": "stop", "src": "/alarm.wav"}));

    on_session(&sess, |s| s.stop_all());
    let p = tc.read();
    assert_eq!(p["ops"][0]["op"], "stop");
    assert!(p["ops"][0].get("src").is_none());
}

#[test]
fn motion() {
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        s.set_motion(wire::Motion::Reduced);
        panel()
    });
    let m = tc.read();
    assert_eq!(m["motion"], "reduced");

    let sess = srx.recv().unwrap();
    on_session(&sess, |s| s.set_motion(wire::Motion::Full));
    let p = tc.read();
    let ops = p["ops"].as_array().unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0], json!({"op": "motion", "motion": "full"}));
}

#[test]
fn submit_focus() {
    let (tx, rx) = channel();
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        let tx1 = tx.clone();
        let tx2 = tx.clone();
        s.on_focus(move |focused| {
            let _ = tx1.send(format!("focus {focused}"));
        });
        panel().kids([text_field("").on_submit(move |v| {
            let _ = tx2.send(format!("submit {v}"));
        })])
    });
    let m = tc.read();
    let (id, seq) = (kid_ids(&m)[0], seq_of(&m));
    let sess = srx.recv().unwrap();

    tc.event_value(id, "submit", json!("hi"), seq);
    expect_fire(&rx, "submit hi");
    tc.event_value(id, "submit", json!("hi"), seq);
    expect_fire(&rx, "submit hi");

    tc.event_value(0, "focus", json!(false), seq);
    expect_fire(&rx, "focus false");
    assert!(!on_session(&sess, |s| s.focused()));
}

#[test]
fn tab_keep() {
    let (tx, rx) = channel();
    let (stx, srx) = channel();
    let keep = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let keep2 = keep.clone();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        let tx = tx.clone();
        let keep = keep2.clone();
        panel().kids([text_field("").on_tab(move |shift, v, caret| {
            let _ = tx.send((shift, v.to_string(), caret));
            keep.load(std::sync::atomic::Ordering::SeqCst)
        })])
    });
    let m = tc.read();
    let (id, seq) = (kid_ids(&m)[0], seq_of(&m));
    let sess = srx.recv().unwrap();

    tc.event_value(id, "tab", json!({"shift": false, "value": "ab", "caret": 1}), seq);
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), (false, "ab".into(), 1));

    keep.store(false, std::sync::atomic::Ordering::SeqCst);
    tc.event_value(id, "tab", json!({"shift": true, "value": "ab", "caret": 1}), seq);
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), (true, "ab".into(), 1));

    let op = loop {
        let p = tc.read();
        if let Some(o) = p["ops"].as_array().and_then(|ops| ops.iter().find(|o| o["cmd"] == "tabout")).cloned() {
            break o;
        }
    };
    assert_eq!(op["value"], "-1");
    assert_eq!(op["id"], id);

    let echoed = on_session(&sess, |s| s.root().unwrap().children()[0].prop_str("value"));
    assert_eq!(echoed.as_deref(), Some("ab"));
}

#[test]
fn span_click() {
    let (tx, rx) = channel();
    let mut tc = dial(move |_| {
        let tx = tx.clone();
        panel().kids([rich_text([Span::new("see "), Span::new("here").action("open")]).on_span_click(move |a| {
            let _ = tx.send(a.to_string());
        })])
    });
    let m = tc.read();
    tc.event_value(kid_ids(&m)[0], "span-click", json!("open"), seq_of(&m));
    expect_fire(&rx, "open");
}

#[test]
fn fonts() {
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        s.add_font("Body", ["/fonts/body.ttf"]);
        s.add_font("Body", ["/fonts/body.ttf", "/fonts/body-italic.ttf"]);
        s.set_fonts("Body", "", None::<&str>);
        panel()
    });
    let m = tc.read();
    let fonts = m["resources"]["fonts"].as_array().unwrap();
    assert_eq!(fonts.len(), 1);
    assert_eq!(fonts[0]["family"], "Body");
    assert_eq!(fonts[0]["srcs"], json!(["/fonts/body.ttf", "/fonts/body-italic.ttf"]));
    assert_eq!(m["fonts"]["ui"], "Body");
    assert_eq!(m["fonts"]["mono"], "");

    let sess = srx.recv().unwrap();
    on_session(&sess, |s| {
        s.add_font("Body", ["/fonts/body.ttf", "/fonts/body-bold.ttf"]);
        s.set_fonts("Body", "Code", ["CJK"]);
    });
    let p = tc.read();
    let ops = p["ops"].as_array().unwrap();
    assert_eq!(ops.len(), 2);
    assert_eq!(ops[0]["op"], "resource");
    assert_eq!(ops[0]["fonts"], json!([{"family": "Body", "srcs": ["/fonts/body-bold.ttf"]}]));
    assert_eq!(ops[1]["op"], "fonts");
    assert_eq!(ops[1]["ui"], "Body");
    assert_eq!(ops[1]["mono"], "Code");
    assert_eq!(ops[1]["fallback"], json!(["CJK"]));
}

#[test]
fn range_clamp() {
    let (tx, rx) = channel();
    let mut tc = dial(move |_| {
        let tx1 = tx.clone();
        let tx2 = tx.clone();
        let rows_fn = move |tx: Sender<String>| {
            move |start: i32, end: i32| {
                let _ = tx.send(format!("{start}-{end}"));
                Vec::new()
            }
        };
        panel().kids([
            table([Col::new("id", "ID")], 10).rows_func(rows_fn(tx1)),
            table([Col::new("id", "ID")], 1_000_000_000).rows_func(rows_fn(tx2)),
        ])
    });
    let m = tc.read();
    let (ids, seq) = (kid_ids(&m), seq_of(&m));

    tc.event_value(ids[0], "visible-range", json!({"start": -5, "end": 1e12}), seq);
    expect_fire(&rx, "0-9");

    tc.event_value(ids[1], "visible-range", json!({"start": 0, "end": 1e12}), seq);
    expect_fire(&rx, "0-4095");
}

#[test]
fn toggle_unknown() {
    let (tx, rx) = channel();
    let mut tc = dial(move |_| {
        let tx = tx.clone();
        let items = vec![
            TreeItem {
                key: "a".into(),
                cells: vec!["a".into()],
                kids: vec![TreeItem { key: "a1".into(), cells: vec!["a1".into()], kids: vec![] }],
            },
            TreeItem { key: "b".into(), cells: vec!["b".into()], kids: vec![] },
        ];
        panel().kids([tree([Col::new("n", "N")], items).on_row_toggle(move |key, expanded| {
            let _ = tx.send(format!("{key} {expanded}"));
        })])
    });
    let m = tc.read();
    let (id, seq) = (kid_ids(&m)[0], seq_of(&m));

    for key in ["zaphod", "b", "a1"] {
        tc.event_value(id, "toggle", json!({"key": key}), seq);
    }
    expect_quiet(&rx);

    tc.event_value(id, "toggle", json!({"key": "a"}), seq);
    expect_fire(&rx, "a true");
}

#[test]
fn update_full() {
    let (tx, rx) = channel();
    let mut tc = dial(move |s| {
        let s = s.clone();
        let tx = tx.clone();
        panel().kids([button("go").on_click(move || {
            for i in 0..200 {
                let tx = tx.clone();
                s.update(move || {
                    if i == 199 {
                        let _ = tx.send("done".into());
                    }
                });
            }
        })])
    });
    let m = tc.read();
    tc.event(kid_ids(&m)[0], "click", seq_of(&m));
    expect_fire(&rx, "done");
}

#[test]
fn set_same() {
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        let lbl = label("a");
        let lbl2 = lbl.clone();
        let bx = checkbox("x", false);
        let bx2 = bx.clone();
        bx.on_toggle(move |on| {
            bx2.set_checked(on);
            lbl2.set_text("a");
        });
        panel().kids([bx, lbl])
    });
    let m = tc.read();
    let box_id = kid_ids(&m)[0];
    let sess = srx.recv().unwrap();

    on_session(&sess, |s| {
        let kids = s.root().unwrap().children();
        kids[1].set_text("a");
        kids[0].set_checked(false);
    });
    let p = tc.read();
    assert_eq!(set_keys(&p), vec!["checked"]);

    tc.event_value(box_id, "toggle", json!(true), seq_of(&p));
    assert_eq!(set_keys(&tc.read()), vec!["checked"]);
}

#[test]
fn set_slice() {
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        panel().kids([rich_text([Span::new("a")])])
    });
    tc.read();
    let sess = srx.recv().unwrap();

    on_session(&sess, |s| {
        s.root().unwrap().children()[0].set_spans([Span::new("b")]);
    });
    assert_eq!(set_keys(&tc.read()), vec!["spans"]);
}

// ---- auth_test.go --------------------------------------------------------------------------

#[test]
fn close_fresh() {
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        panel()
    });
    let m = tc.read();
    let sid = m["sid"].as_str().unwrap().to_string();
    let sess = srx.recv().unwrap();

    sess.close();
    assert!(sess.done().wait_timeout(Duration::from_secs(2)), "close did not end session");
    tc.expect_closed();

    tc.redial(&sid, seq_of(&m));
    let m2 = tc.read();
    assert_eq!(m2["t"], "mount");
    assert_ne!(m2["sid"].as_str().unwrap(), sid);
    assert!(srx.recv_timeout(Duration::from_secs(2)).is_ok());
    assert!(srx.try_recv().is_err());
}

#[test]
fn resume_grace() {
    let (stx, srx) = channel();
    let mut tc = dial_opts(
        move |s| {
            let _ = stx.send(s.handle());
            panel()
        },
        Options { resume_grace: Duration::from_millis(50), ..Default::default() },
    );
    let m = tc.read();
    let sid = m["sid"].as_str().unwrap().to_string();
    let sess = srx.recv().unwrap();

    let _ = tc.ws.close(None);
    let _ = tc.ws.flush();
    assert!(sess.done().wait_timeout(Duration::from_secs(2)), "session outlived 50ms grace");

    tc.redial(&sid, seq_of(&m));
    let m2 = tc.read();
    assert_eq!(m2["t"], "mount");
    assert_ne!(m2["sid"].as_str().unwrap(), sid);
}

#[test]
fn cookies() {
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        s.set_cookie(&http::Cookie {
            name: "login".into(),
            value: "abc".into(),
            max_age: 60,
            http_only: true,
            ..Default::default()
        });
        panel()
    });
    let m = tc.read();
    assert_eq!(m["cookies"], json!(["login=abc; Path=/; Max-Age=60"]));

    let sess = srx.recv().unwrap();
    on_session(&sess, |s| {
        s.set_cookie(&http::Cookie { name: "login".into(), max_age: -1, ..Default::default() });
    });
    let p = tc.read();
    let ops = p["ops"].as_array().unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0], json!({"op": "cookie", "cookie": "login=; Path=/; Max-Age=0"}));
}

#[test]
fn cookie_resume() {
    let (stx, srx) = channel();
    let mut tc = dial(move |s| {
        let _ = stx.send(s.handle());
        panel()
    });
    let m = tc.read();
    let sid = m["sid"].as_str().unwrap().to_string();
    let sess = srx.recv().unwrap();

    let _ = tc.ws.close(None);
    let _ = tc.ws.flush();
    wait_disconnected(&sess);

    on_session(&sess, |s| {
        s.set_cookie(&http::Cookie { name: "login".into(), value: "abc".into(), ..Default::default() });
    });

    tc.redial(&sid, seq_of(&m));
    let mut got: Vec<String> = Vec::new();
    while got.is_empty() {
        let msg = tc.read();
        if msg["t"] == "mount" {
            if let Some(arr) = msg["cookies"].as_array() {
                got.extend(arr.iter().filter_map(|v| v.as_str().map(String::from)));
            }
        } else if let Some(ops) = msg["ops"].as_array() {
            for o in ops {
                if o["op"] == "cookie" {
                    if let Some(c) = o["cookie"].as_str() {
                        got.push(c.to_string());
                    }
                }
            }
        }
    }
    assert_eq!(got, vec!["login=abc; Path=/"]);
}

// ---- client_test.go ------------------------------------------------------------------------

#[test]
fn client_reply() {
    let (tx, rx) = channel();
    let mut tc = dial(move |s| {
        let s = s.clone();
        let tx = tx.clone();
        panel().kids([button("paste").on_click(move || {
            let tx1 = tx.clone();
            let tx2 = tx.clone();
            s.read_clipboard(move |t| {
                let _ = tx1.send(format!("a:{t}"));
            });
            s.read_clipboard(move |t| {
                let _ = tx2.send(format!("b:{t}"));
            });
        })])
    });
    let m = tc.read();
    tc.event(kid_ids(&m)[0], "click", seq_of(&m));
    let ids = request_ids(&tc.read());
    assert_eq!(ids.len(), 2);

    tc.reply(ids[1] + 100, json!("stray"));
    tc.reply(ids[1], json!("second"));
    tc.reply(ids[0], json!("first"));
    tc.reply(ids[0], json!("again"));
    expect_fire(&rx, "b:second");
    expect_fire(&rx, "a:first");
    expect_quiet(&rx);
}

#[test]
fn client_disconnect() {
    let (tx, rx) = channel::<Result<Vec<String>, Error>>();
    let (stx, srx) = channel();
    let tx_mount = tx.clone();
    let mut tc = dial_opts(
        move |s| {
            let _ = stx.send(s.handle());
            let s2 = s.clone();
            let tx = tx_mount.clone();
            panel().kids([button("open").on_click(move || {
                let tx = tx.clone();
                s2.open_dialog(FileDialog::default(), move |res| {
                    let _ = tx.send(res);
                });
            })])
        },
        Options { resume_grace: Duration::from_millis(300), ..Default::default() },
    );
    let sess = srx.recv().unwrap();

    let expect_disc = |rx: &Receiver<Result<Vec<String>, Error>>, why: &str| {
        let res = rx.recv_timeout(Duration::from_secs(2)).unwrap_or_else(|_| panic!("{why}: callback never ran"));
        assert!(matches!(res, Err(Error::Disconnected)), "{why}: got {res:?}, want Error::Disconnected");
    };

    let m = tc.read();
    let sid = m["sid"].as_str().unwrap().to_string();
    tc.event(kid_ids(&m)[0], "click", seq_of(&m));
    let patch = tc.read();
    let ids = request_ids(&patch);
    tc.redial(&sid, seq_of(&patch));
    expect_disc(&rx, "after client went away");
    tc.read();
    tc.reply(ids[0], json!(["/late"]));
    assert!(rx.recv_timeout(Duration::from_millis(150)).is_err(), "callback ran twice");

    let _ = tc.ws.close(None);
    let _ = tc.ws.flush();
    wait_disconnected(&sess);

    let tx2 = tx.clone();
    on_session(&sess, move |s| {
        let s_retry = s.clone();
        let tx_inner = tx2.clone();
        s.open_dialog(FileDialog::default(), move |res| {
            let _ = tx2.send(res);
            let tx3 = tx_inner.clone();
            s_retry.open_dialog(FileDialog::default(), move |res2| {
                let _ = tx3.send(res2);
            });
        });
    });

    assert!(sess.done().wait_timeout(Duration::from_secs(2)), "session outlived grace");
    expect_disc(&rx, "after session ended");
    expect_disc(&rx, "retry after session ended");
    assert!(rx.recv_timeout(Duration::from_millis(150)).is_err(), "callback ran twice after session ended");
}

#[test]
fn client_mount() {
    let (tx, rx) = channel();
    let mut tc = dial(move |s| {
        let tx = tx.clone();
        s.read_clipboard(move |t| {
            let _ = tx.send(t);
        });
        panel()
    });
    tc.read();
    let ids = request_ids(&tc.read());
    assert_eq!(ids.len(), 1);
    tc.reply(ids[0], json!("x"));
    expect_fire(&rx, "x");
}

// ---- filedrop_test.go ----------------------------------------------------------------------

fn drop_mount(tx: Sender<String>) -> impl Fn(&Session) -> Node + Send + Sync + 'static {
    move |s: &Session| {
        let tx1 = tx.clone();
        let tx2 = tx.clone();
        s.on_file_drag(move |over| {
            let _ = tx1.send(format!("drag {over}"));
        });
        s.on_file_drop(move |files, x, y| {
            let mut out = format!("drop {x},{y}");
            for f in files {
                out.push_str(&format!(" {}|{}|{}", f.name, f.type_, String::from_utf8_lossy(&f.data)));
            }
            let _ = tx2.send(out);
        });
        panel()
    }
}

#[test]
fn drop_chunks() {
    let (tx, rx) = channel();
    let mut tc = dial(drop_mount(tx));
    let m = tc.read();
    assert_eq!(m["fileCap"], 32 * 1024 * 1024);

    tc.event_value(0, "filedrag", json!(true), 0);
    expect_fire(&rx, "drag true");
    tc.event_value(0, "filedrag", json!(false), 0);
    expect_fire(&rx, "drag false");

    let a = File { name: "a.txt".into(), type_: "text/plain".into(), data: b"hello world".to_vec() };
    let b = File { name: "b.bin".into(), type_: String::new(), data: vec![] };
    let c = File { name: "c.txt".into(), type_: "text/plain".into(), data: b"tail".to_vec() };
    tc.drop_start(12.5, 40.0, &[a.clone(), b, c.clone()]);
    tc.drop_data(0, &a.data[..5]);
    tc.drop_data(0, &a.data[5..]);
    tc.drop_data(2, &c.data);
    tc.drop_end();
    expect_fire(&rx, "drop 12.5,40 a.txt|text/plain|hello world b.bin|| c.txt|text/plain|tail");
}

#[test]
fn drop_rejects() {
    let (tx, rx) = channel();
    let mut tc = dial_opts(drop_mount(tx), Options { max_drop_bytes: 10, ..Default::default() });
    let m = tc.read();
    let (sid, seq) = (m["sid"].as_str().unwrap().to_string(), seq_of(&m));

    let over = File { name: "big".into(), type_: String::new(), data: b"0123456789a".to_vec() };
    tc.drop_start(1.0, 1.0, &[over.clone()]);
    tc.drop_data(0, &over.data);
    tc.drop_end();
    expect_quiet(&rx);

    let split = [
        File { name: "x".into(), type_: String::new(), data: b"123456".to_vec() },
        File { name: "y".into(), type_: String::new(), data: b"123456".to_vec() },
    ];
    tc.drop_start(1.0, 1.0, &split);
    tc.drop_end();
    expect_quiet(&rx);

    tc.drop_start(1.0, 1.0, &[File { name: "z".into(), type_: String::new(), data: b"abc".to_vec() }]);
    tc.drop_data(0, b"abcd");
    tc.drop_end();
    expect_quiet(&rx);

    let f = File { name: "short".into(), type_: String::new(), data: b"abcdef".to_vec() };
    tc.drop_start(1.0, 1.0, &[f.clone()]);
    tc.drop_data(0, &f.data[..3]);
    tc.drop_end();
    expect_quiet(&rx);

    tc.drop_start(1.0, 1.0, &[f.clone()]);
    tc.drop_data(0, &f.data[..3]);
    tc.redial(&sid, seq);
    tc.read();
    tc.drop_data(0, &f.data[3..]);
    tc.drop_end();
    expect_quiet(&rx);

    let ok = File { name: "ok".into(), type_: String::new(), data: b"fits".to_vec() };
    tc.drop_start(2.0, 3.0, &[ok.clone()]);
    tc.drop_data(0, &ok.data);
    tc.drop_end();
    expect_fire(&rx, "drop 2,3 ok||fits");
}

// ---- assets_test.go (WS + HTTP) ------------------------------------------------------------

#[test]
fn handler_fonts() {
    let data = b"wOF2 font bytes for handler_fonts".to_vec();
    let data2 = data.clone();
    let mut tc = dial_handler(
        move |s| {
            s.add_font_data("Body", [data2.clone()]);
            panel()
        },
        Options::default(),
    );
    let m = tc.read();
    let src = m["resources"]["fonts"][0]["srcs"][0].as_str().unwrap().to_string();
    let (head, body) = tc.http_get(&src);
    assert!(head.contains("Content-Type: font/woff2"), "{head}");
    assert_eq!(body, data);

    // Default mux serves app font routes alongside stored font hashes via serve_listener
    http::handle_func("/fonts/handler_fonts_app.ttf", |_, w| w.write(b"app"));
    let tc_def = dial(|_| panel());
    let (_, app_body) = tc_def.http_get("/fonts/handler_fonts_app.ttf");
    assert_eq!(app_body, b"app");
    let (_, stored_body) = tc_def.http_get(&src);
    assert_eq!(stored_body, data);
}
