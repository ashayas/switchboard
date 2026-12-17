#![cfg(all(feature = "sdk", unix))]

use caution::{Conn, Session, SessionHandle};
use caution_term::{view_menu, Options, Tab, Window, WindowOptions, DEFAULT_FONT_SIZE, LOOKS};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

const SELECTION_BG: &str = "#3e4f6a";

struct Screen {
    client: Arc<caution::MemConn>,
    rx: mpsc::Receiver<Value>,
    handle: SessionHandle,
    grid: i32,
    seq: i64,
    lines: BTreeMap<i32, Vec<Value>>,
    last_theme_bg: String,
}

impl Drop for Screen {
    fn drop(&mut self) {
        self.client.close();
        self.handle.close();
    }
}

impl Screen {
    fn open(opts: Options) -> (Self, caution::Pinned<Rc<Tab>>, caution::Pinned<Window>) {
        let (server, client) = caution::mem_pair();
        let client = Arc::new(client);
        let (tx, rx) = mpsc::channel();
        let reader_conn = client.clone();
        std::thread::spawn(move || {
            while let Ok(bytes) = reader_conn.read_message() {
                if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                    if tx.send(v).is_err() {
                        break;
                    }
                }
            }
        });

        let (ptx, prx) = mpsc::sync_channel(1);
        let handle = caution::serve_conn(
            Box::new(server),
            move |s: &Session| {
                let w = Window::new(s, WindowOptions::default());
                let t = w.open(opts.clone());
                let _ = ptx.send((s.pin(t), s.pin(w.clone())));
                w.node()
            },
            &caution::Options::default(),
            "vw=800&vh=600",
        );

        let (tab, win) = prx
            .recv_timeout(Duration::from_secs(5))
            .expect("mount did not run");

        let mount = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("no mount message");
        let grid = find_grid(&mount["root"]).expect("no termgrid in mount");
        let seq = mount["seq"].as_i64().unwrap_or(0);

        let sc = Screen {
            client,
            rx,
            handle,
            grid,
            seq,
            lines: BTreeMap::new(),
            last_theme_bg: String::new(),
        };
        (sc, tab, win)
    }

    fn send(&self, ev: &str, value: Value) {
        let msg = json!({
            "t": "ev",
            "id": self.grid,
            "ev": ev,
            "value": value,
            "seq": self.seq,
        });
        self.client
            .write_message(msg.to_string().as_bytes())
            .expect("write_message");
    }

    fn row(&self, y: i32) -> String {
        let mut chars: Vec<char> = Vec::new();
        if let Some(runs) = self.lines.get(&y) {
            for r in runs {
                let x = r["x"].as_i64().unwrap_or(0) as usize;
                while chars.len() < x {
                    chars.push(' ');
                }
                let text: Vec<char> = r["t"].as_str().unwrap_or("").chars().collect();
                chars.truncate(x);
                chars.extend(text);
            }
        }
        let s: String = chars.into_iter().collect();
        s.trim_end_matches(' ').to_string()
    }

    fn bg_at(&self, y: i32, x: i32) -> String {
        if let Some(runs) = self.lines.get(&y) {
            for r in runs {
                let rx = r["x"].as_i64().unwrap_or(0) as i32;
                let len = r["t"].as_str().unwrap_or("").chars().count() as i32;
                if x >= rx && x < rx + len {
                    return r["b"].as_str().unwrap_or("").to_string();
                }
            }
        }
        String::new()
    }

    fn shows(&self, text: &str) -> bool {
        (0..10).any(|y| self.row(y) == text)
    }

    fn apply_props(&mut self, p: &serde_json::Map<String, Value>) {
        for (k, v) in p {
            if let Some(rest) = k.strip_prefix("line:") {
                if let Ok(y) = rest.parse::<i32>() {
                    let runs = v.as_array().cloned().unwrap_or_default();
                    self.lines.insert(y, runs);
                }
            }
        }
    }

    fn until(&mut self, desc: &str, mut ok: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ok(self) {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                panic!("timed out waiting for {desc}; screen:\n{}", self.dump());
            }
            match self.rx.recv_timeout(rem.min(Duration::from_millis(500))) {
                Ok(m) => {
                    if let Some(s) = m["seq"].as_i64() {
                        self.seq = s;
                    }
                    if let Some(bg) = m["theme"]["bg"].as_str() {
                        self.last_theme_bg = bg.to_string();
                    }
                    if let Some(ops) = m["ops"].as_array() {
                        for op in ops {
                            if op["op"] == "set" && op["id"].as_i64() == Some(self.grid as i64) {
                                if let Some(p) = op["p"].as_object() {
                                    self.apply_props(p);
                                }
                            }
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("disconnected waiting for {desc}; screen:\n{}", self.dump());
                }
            }
        }
    }

    fn dump(&self) -> String {
        (0..10).map(|y| self.row(y)).collect::<Vec<_>>().join("\n")
    }
}

fn find_grid(n: &Value) -> Option<i32> {
    if n["type"] == "termgrid" {
        return n["id"].as_i64().map(|id| id as i32);
    }
    if let Some(kids) = n["kids"].as_array() {
        for k in kids {
            if let Some(id) = find_grid(k) {
                return Some(id);
            }
        }
    }
    None
}

fn query_tab<R: Send + 'static>(
    tab: &caution::Pinned<Rc<Tab>>,
    f: impl FnOnce(&Rc<Tab>) -> R + Send + 'static,
) -> R {
    let (tx, rx) = mpsc::sync_channel(1);
    tab.update(move |t| {
        let _ = tx.send(f(t));
    });
    rx.recv_timeout(Duration::from_secs(5))
        .expect("query_tab timed out")
}

#[test]
fn one_write_renders_as_one_frame() {
    // Port of Go TestOneWriteRendersAsOneFrame: one >32KB write with row 0 going A then B.
    // Record the child's write duration on row 2; RENDER_MAX (16ms) intentionally permits a
    // mid-write frame if the OS takes longer than 16ms to drain the PTY under heavy CPU load.
    let script = r#"python3 -c '
import os, time
data = (b"\x1b[2J\x1b[1;1HA" + (b"\x1b[6;1Hfiller" * 2731) + b"\x1b[1;1HB")
time.sleep(0.2)
t0 = time.monotonic()
mv = memoryview(data)
while mv:
    n = os.write(1, mv)
    mv = mv[n:]
ms = int((time.monotonic() - t0) * 1000)
os.write(1, f"\x1b[3;1Hms={ms}".encode())
time.sleep(30)
'"#;
    let (mut sc, _tab, _win) = Screen::open(Options {
        argv: vec!["/bin/sh".into(), "-c".into(), script.into()],
        ..Default::default()
    });
    sc.send("grid-size", json!({"cols": 20, "rows": 10}));
    let mut saw_a = false;
    sc.until("the end of the write", |sc| {
        saw_a = saw_a || sc.row(0) == "A";
        sc.row(0) == "B" && sc.row(2).starts_with("ms=")
    });
    let write_ms: u64 = sc
        .row(2)
        .strip_prefix("ms=")
        .and_then(|s| s.parse().ok())
        .unwrap_or(u64::MAX);
    if write_ms < 14 {
        assert!(
            !saw_a,
            "drew row 0 as A in the middle of a {write_ms}ms single write"
        );
    }
}

#[test]
fn scrollback_and_selection_work_on_real_output() {
    // Port of Go TestScrollbackAndSelectionWorkOnRealOutput.
    let (mut sc, tab, _win) = Screen::open(Options {
        argv: vec![
            "/bin/sh".into(),
            "-c".into(),
            "seq 1 60; printf 'alpha beta\\n'; sleep 30".into(),
        ],
        ..Default::default()
    });
    sc.send("grid-size", json!({"cols": 20, "rows": 10}));
    sc.until("the program's output", |sc| sc.row(8) == "alpha beta");
    assert_eq!(sc.row(0), "53");

    sc.send(
        "term-mouse",
        json!({"kind": "wheel", "x": 0, "y": 0, "dy": -5}),
    );
    sc.until("scrolling back five lines", |sc| sc.row(0) == "48");

    sc.send(
        "term-mouse",
        json!({"kind": "wheel", "x": 0, "y": 0, "dy": 5}),
    );
    sc.until("scrolling back to the end", |sc| sc.row(0) == "53");

    sc.send(
        "term-mouse",
        json!({"kind": "press", "x": 7, "y": 8, "button": 1, "count": 2}),
    );
    sc.send(
        "term-mouse",
        json!({"kind": "release", "x": 7, "y": 8, "button": 1}),
    );
    sc.until("the word highlighted", |sc| {
        sc.bg_at(8, 6) == SELECTION_BG
    });
    assert_eq!(query_tab(&tab, |t| t.selected_text()), "beta");
    assert_ne!(
        sc.bg_at(8, 0),
        SELECTION_BG,
        "alpha is highlighted after selecting beta"
    );

    sc.send(
        "term-mouse",
        json!({"kind": "press", "x": 0, "y": 7, "button": 1, "count": 1}),
    );
    sc.send(
        "term-mouse",
        json!({"kind": "drag", "x": 4, "y": 8, "button": 1}),
    );
    sc.send(
        "term-mouse",
        json!({"kind": "release", "x": 4, "y": 8, "button": 1}),
    );
    sc.until("the drag highlighted", |sc| {
        sc.bg_at(7, 0) == SELECTION_BG && sc.bg_at(8, 6) != SELECTION_BG
    });
    assert_eq!(query_tab(&tab, |t| t.selected_text()), "60\nalpha");
}

#[test]
fn margins_past_screen_do_not_end_app() {
    // Port of Go TestMarginsPastTheScreenDoNotEndTheApp.
    let (mut sc, _tab, _win) = Screen::open(Options {
        argv: vec![
            "/bin/sh".into(),
            "-c".into(),
            r#"printf '\033[1;9999r\033[L\033[?69h\033[1;9999s\033[9999C\033[@\033[P\033H\r'; printf 'still here\n'; sleep 30"#.into(),
        ],
        ..Default::default()
    });
    sc.send("grid-size", json!({"cols": 20, "rows": 10}));
    sc.until("output after the margins", |sc| sc.shows("still here"));
}

#[test]
fn repeat_count_is_bounded_by_screen() {
    // Port of Go TestRepeatCountIsBoundedByTheScreen.
    let (mut sc, tab, _win) = Screen::open(Options {
        argv: vec![
            "/bin/sh".into(),
            "-c".into(),
            r#"printf 'A\033[65535b\nend\n'; sleep 30"#.into(),
        ],
        ..Default::default()
    });
    sc.send("grid-size", json!({"cols": 20, "rows": 10}));
    sc.until("the output after the repeat", |sc| sc.shows("end"));
    let lines = query_tab(&tab, |t| t.scrollback_len());
    assert!(
        lines <= 20,
        "a repeat count of 65535 pushed {lines} lines into scrollback on a 20x10 screen"
    );
}

#[test]
fn rows_going_blank_as_frame_changes_are_cleared() {
    // Port of Go TestRowsGoingBlankAsTheFrameChangesAreCleared.
    let script = r#"
for i in 1 2 3 4 5 6 7 8 9 10; do printf '\033[%d;1Hstale' $i; done
sleep 0.3
printf '\033[44m'
for i in 3 4 5 6 7 8 9 10; do printf '\033[%d;1H%20s' $i ''; done
printf '\033[0m\033[2;1Hdone\033[K'
sleep 30
"#;
    let (mut sc, _tab, _win) = Screen::open(Options {
        argv: vec!["/bin/sh".into(), "-c".into(), script.into()],
        ..Default::default()
    });
    sc.send("grid-size", json!({"cols": 20, "rows": 10}));
    sc.until("the first screen", |sc| sc.row(9) == "stale");
    sc.until("the second screen", |sc| sc.row(1) == "done");
    for y in 2..10 {
        assert_eq!(
            sc.row(y),
            "",
            "row {y} still shows {:?} after it was blanked",
            sc.row(y)
        );
    }
}

#[test]
fn frame_follows_osc11() {
    // Port of Go TestFrameFollowsOSC11.
    let script = r#"
printf '\033]11;#101010\033\\'
printf '\033[48;2;16;16;16m\033[1;1H%20s' ''
printf '\033[48;2;68;68;68m'
for i in 2 3 4 5 6 7 8 9; do printf '\033[%d;1H%20s' $i ''; done
printf '\033[48;2;16;16;16m\033[10;1Hdone\033[K'
sleep 30
"#;
    let (mut sc, tab, _win) = Screen::open(Options {
        argv: vec!["/bin/sh".into(), "-c".into(), script.into()],
        ..Default::default()
    });
    sc.send("grid-size", json!({"cols": 20, "rows": 10}));
    sc.until("the region", |sc| sc.row(9) == "done");
    assert_eq!(query_tab(&tab, |t| t.frame()), "#101010");
}

#[test]
fn window_tabs_menus_looks_and_lifecycle() {
    let root = caution::panel();
    let s = Session::headless(root.clone());

    let empties = Arc::new(AtomicUsize::new(0));
    let changes = Arc::new(AtomicUsize::new(0));
    let w = Window::new(
        &s,
        WindowOptions {
            font_size: 16.0,
            look: "CRT".into(),
            on_empty: Some(Rc::new({
                let empties = empties.clone();
                move || {
                    empties.fetch_add(1, Ordering::SeqCst);
                }
            })),
            on_change: Some(Rc::new({
                let changes = changes.clone();
                move || {
                    changes.fetch_add(1, Ordering::SeqCst);
                }
            })),
            ..Default::default()
        },
    );
    root.add(w.node());

    assert_eq!(w.font_size(), 16.0);
    assert_eq!(w.look(), "CRT");

    // Layer carries the CRT FX shader.
    let layer = w.node().children()[0].clone();
    assert!(layer.prop("effect")["frag"]
        .as_str()
        .unwrap_or("")
        .contains("vec4 effect(vec2 uv)"));
    assert_eq!(layer.prop("effect")["animate"], json!(true));

    // Setting Look to "None" clears the effect prop to null.
    w.set_look("None");
    assert_eq!(w.look(), "None");
    assert_eq!(layer.prop("effect"), Value::Null);

    // Unknown look falls back to "None".
    w.set_look("Nonexistent");
    assert_eq!(w.look(), "None");

    // View menu actions update font size, look, and invoke callback.
    let menu_hits = Arc::new(AtomicUsize::new(0));
    let menu = view_menu(&w, {
        let menu_hits = menu_hits.clone();
        move || {
            menu_hits.fetch_add(1, Ordering::SeqCst);
        }
    });
    assert_eq!(menu.title, "View");
    assert_eq!(menu.items.len(), 7);
    // Bigger
    menu.items[0].on_pick.as_ref().unwrap()();
    assert_eq!(w.font_size(), 17.0);
    // Smaller
    menu.items[1].on_pick.as_ref().unwrap()();
    assert_eq!(w.font_size(), 16.0);
    // Actual Size
    menu.items[2].on_pick.as_ref().unwrap()();
    assert_eq!(w.font_size(), DEFAULT_FONT_SIZE);
    // Look submenu has all 11 looks with checkmark on current ("None")
    assert_eq!(menu.items[4].items.len(), LOOKS.len());
    assert!(menu.items[4].items[0].title.starts_with("✓  None"));
    assert!(menu.items[4].items[1].title.starts_with("    CRT"));
    // Next Look -> "CRT"
    menu.items[5].on_pick.as_ref().unwrap()();
    assert_eq!(w.look(), "CRT");
    // Previous Look -> "None"
    menu.items[6].on_pick.as_ref().unwrap()();
    assert_eq!(w.look(), "None");
    assert_eq!(menu_hits.load(Ordering::SeqCst), 5);

    // Open two tabs: multi-tab row appears at layer child 1.
    let t1 = w.open(Options {
        argv: vec!["/bin/sh".into()],
        ..Default::default()
    });
    assert_eq!(w.tabs().len(), 1);
    assert_eq!(layer.children().len(), 2); // strip + grid

    let t2 = w.open(Options {
        argv: vec!["/bin/zsh".into()],
        ..Default::default()
    });
    assert_eq!(w.tabs().len(), 2);
    assert_eq!(layer.children().len(), 3); // strip + row + grid
    assert!(Rc::ptr_eq(&w.active().unwrap(), &t2));

    // Step wraps cleanly.
    w.step(1);
    assert!(Rc::ptr_eq(&w.active().unwrap(), &t1));
    w.step(-1);
    assert!(Rc::ptr_eq(&w.active().unwrap(), &t2));

    // Font size propagates to all tab grids.
    w.set_font_size(20.0);
    assert_eq!(t1.grid_node().prop_f64("size"), Some(20.0));
    assert_eq!(t2.grid_node().prop_f64("size"), Some(20.0));

    // Close unstarted tabs immediately triggers exited & on_empty when last closes.
    w.close(&t2);
    assert_eq!(w.tabs().len(), 1);
    assert_eq!(layer.children().len(), 2); // row removed
    assert_eq!(empties.load(Ordering::SeqCst), 0);

    w.close(&t1);
    assert_eq!(w.tabs().len(), 0);
    assert_eq!(empties.load(Ordering::SeqCst), 1);
    assert!(changes.load(Ordering::SeqCst) >= 4);
}

#[test]
fn tab_restart_launches_fresh_process() {
    let counter = Arc::new(AtomicUsize::new(0));
    let marker = std::env::temp_dir().join(format!(
        "caution-term-restart-{}.txt",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&marker);
    let script = format!(
        "echo run >> '{}'; printf 'run-%s\\n' \"$(wc -l < '{}' | tr -d ' ')\"; sleep 30",
        marker.display(),
        marker.display()
    );
    let (mut sc, tab, _win) = Screen::open(Options {
        argv: vec!["/bin/sh".into(), "-c".into(), script],
        ..Default::default()
    });
    sc.send("grid-size", json!({"cols": 20, "rows": 10}));
    sc.until("first run", |sc| sc.shows("run-1"));

    let restarted = Arc::new(AtomicBool::new(false));
    let r = restarted.clone();
    tab.update(move |t| {
        t.restart();
        r.store(true, Ordering::SeqCst);
    });
    sc.until("second run after restart", |sc| sc.shows("run-2"));
    assert!(restarted.load(Ordering::SeqCst));
    let _ = std::fs::remove_file(&marker);
    let _ = counter;
}

#[test]
fn tab_ink_light_frame_and_resize_centering() {
    let (mut sc, tab, win) = Screen::open(Options {
        argv: vec![
            "/bin/sh".into(),
            "-c".into(),
            r#"printf '\033]2;hello\007\033]11;#ffffff\007done\n'; sleep 30"#.into(),
        ],
        ..Default::default()
    });
    sc.send("grid-size", json!({"cols": 20, "rows": 10}));
    sc.until("light frame output", |sc| sc.shows("done"));
    assert_eq!(query_tab(&tab, |t| t.frame()), "#ffffff");
    assert_eq!(query_tab(&tab, |t| t.title()), "hello");

    // On a bright white frame (#ffffff), heading ink switches to dark (#000000d9).
    let (tx, rx) = mpsc::sync_channel(1);
    win.update(move |w| {
        let layer = w.node().children()[0].clone();
        let strip = layer.children()[0].clone();
        let heading = strip.children()[0].clone();
        let color = heading.prop_str("color").unwrap_or_default();
        let left = heading.prop("anchors")["left"].as_f64().unwrap_or(0.0);
        let _ = tx.send((color, left));
    });
    let (color, left) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(color, "#000000d9");
    // Viewport width is 800, title "hello" is narrow, so left anchor is centered (> 84).
    assert!(left > 200.0 && left < 450.0, "heading left={left}");
}

#[test]
fn mouse_forwarding_clears_selection_and_copy_paste_works() {
    let root = caution::panel();
    let s = Session::headless(root.clone());
    let w = Window::new(&s, WindowOptions::default());
    root.add(w.node());
    let tab = w.open(Options {
        argv: vec![
            "/bin/sh".into(),
            "-c".into(),
            r#"printf 'hello world\n'; printf '\033[?1000h\033[?1006h'; cat"#.into(),
        ],
        ..Default::default()
    });
    let gid = tab.grid_node().id();
    s.inject(&format!(
        r#"{{"t":"ev","id":{gid},"ev":"grid-size","value":{{"cols":40,"rows":10}},"seq":1}}"#
    ));

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        s.run_pending();
        tab.render();
        if s.take_ops_json().contains("hello world") {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }

    // Shift+double-click overrides mouse reporting and selects "world".
    s.inject(&format!(
        r#"{{"t":"ev","id":{gid},"ev":"term-mouse","value":{{"kind":"press","x":7,"y":0,"button":1,"count":2,"shift":true}},"seq":2}}"#
    ));
    s.inject(&format!(
        r#"{{"t":"ev","id":{gid},"ev":"term-mouse","value":{{"kind":"release","x":7,"y":0,"button":1,"shift":true}},"seq":2}}"#
    ));
    assert!(tab.has_selection());
    assert_eq!(tab.selected_text(), "world");
    assert!(tab.copy_selection());

    // Normal press (without shift) forwards mouse to app and clears selection.
    s.inject(&format!(
        r#"{{"t":"ev","id":{gid},"ev":"term-mouse","value":{{"kind":"press","x":1,"y":0,"button":1,"count":1}},"seq":2}}"#
    ));
    assert!(!tab.has_selection());

    // Paste sanitizes ESC and sends to child.
    tab.paste("ok\x1b!");
    s.close();
}

