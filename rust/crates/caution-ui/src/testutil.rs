//! Test helpers shared by all caution-ui test suites (ports of the Go
//! fixtures `fakeUi`, `richUi`, `realUi`, `layout`, `wantBounds`, `frame`…).
//! Available in-crate under `cfg(test)` and to other crates with the
//! `testing` feature.

use std::sync::Arc;
use std::time::{Duration, Instant};

use caution_gfx::{self as gfx, Cmd, CmdKind, Font, Rect};

use crate::run::{Placed, Run};
use crate::ui::Ui;
use crate::widget::{Key, WidgetId};

fn fixed_measure(adv: impl Fn(&Font) -> f32 + Send + Sync + 'static) -> crate::ui::MeasureFn {
    Arc::new(move |f: &Font, s: &str| {
        let a = adv(f);
        let glyphs: Vec<Placed> =
            s.chars().enumerate().map(|(i, _)| Placed { gid: 1, x: i as f32 * a, cluster: i, face: None }).collect();
        let n = glyphs.len() as f32;
        Arc::new(Run { glyphs, width: n * a, ascent: 10.0, descent: 3.0 })
    })
}

/// Go `fakeUi`: every rune is 7px wide, ascent 10, descent 3.
pub fn fake_ui() -> Ui {
    let mut u = Ui::new();
    u.measure = Some(fixed_measure(|_| 7.0));
    u
}

/// Go `richUi`: like `fake_ui` but monospace runes are 10px.
pub fn rich_ui() -> Ui {
    let mut u = Ui::new();
    u.measure = Some(fixed_measure(|f| if f.mono { 10.0 } else { 7.0 }));
    u
}

/// Go `realUi`: real shaper. Until caution-text lands: the `fake_ui` metrics
/// behind a run cache, like the real shaper's (so benches measure UI cost).
pub fn real_ui() -> Ui {
    use std::collections::HashMap;
    use std::sync::Mutex;
    let inner = fixed_measure(|_| 7.0);
    let cache: Mutex<HashMap<Arc<str>, HashMap<String, Arc<Run>>>> = Mutex::new(HashMap::new());
    let mut u = Ui::new();
    u.measure = Some(Arc::new(move |f: &Font, s: &str| {
        let mut c = cache.lock().unwrap();
        // lookups allocate nothing on hits
        if let Some(r) = c.get(&*f.key).and_then(|m| m.get(s)) {
            return r.clone();
        }
        let r = inner(f, s);
        c.entry(f.key.clone()).or_default().insert(s.to_string(), r.clone());
        r
    }));
    u
}

/// Go `layout(u, root, w, h)`: set root bounds and lay out its kids directly
/// (no frame build, no animation).
pub fn layout(u: &mut Ui, root: WidgetId, w: f32, h: f32) {
    u.set_bounds(root, gfx::r(0.0, 0.0, w, h));
    u.with_widget(root, |wd, cx| wd.layout_children(cx, root));
}

/// Go `wantBounds`.
#[track_caller]
pub fn want_bounds(u: &Ui, w: WidgetId, x: f32, y: f32, wd: f32, ht: f32) {
    let b = u.bounds(w);
    assert!(
        b.x == x && b.y == y && b.w == wd && b.h == ht,
        "bounds = ({},{} {}x{}); want ({},{} {}x{})",
        b.x,
        b.y,
        b.w,
        b.h,
        x,
        y,
        wd,
        ht
    );
}

/// Make `root` the UI root and build one 800x600 frame (Go `mounted`).
pub fn mount(u: &mut Ui, root: WidgetId) {
    u.set_root(root);
    u.build_frame(800.0, 600.0);
}

/// Build a frame at the last size (or 800x600) and return a copy of its commands.
pub fn frame(u: &mut Ui) -> Vec<Cmd> {
    let (w, h) = if u.view_w() > 0.0 { (u.view_w(), u.view_h()) } else { (800.0, 600.0) };
    u.build_frame(w, h).cmds.clone()
}

/// Build `n` frames advancing the pinned clock 16ms each (deterministic animation).
pub fn frames(u: &mut Ui, n: usize) -> Vec<Cmd> {
    let mut out = Vec::new();
    for _ in 0..n {
        advance(u, Duration::from_millis(16));
        out = frame(u);
    }
    out
}

/// Advance the Ui clock (pins it on first use).
pub fn advance(u: &mut Ui, d: Duration) {
    let now = u.now_override.unwrap_or_else(Instant::now);
    u.set_clock(Some(now + d));
}

pub fn count(dl: &[Cmd], kind: CmdKind) -> usize {
    dl.iter().filter(|c| c.kind == kind).count()
}

/// Texts painted, with their origin.
pub fn painted_text(dl: &[Cmd]) -> Vec<(String, f32, f32)> {
    dl.iter().filter(|c| c.kind == CmdKind::Text).map(|c| (c.text.to_string(), c.x, c.y)).collect()
}

pub fn text_at(dl: &[Cmd], s: &str) -> Option<(f32, f32)> {
    dl.iter().find(|c| c.kind == CmdKind::Text && &*c.text == s).map(|c| (c.x, c.y))
}

pub fn fills_of(dl: &[Cmd], c: gfx::Color) -> Vec<Rect> {
    dl.iter().filter(|x| x.kind == CmdKind::Rect && x.color == c).map(|x| x.rect).collect()
}

// ---- input ----

pub fn key(u: &mut Ui, name: &str) -> bool {
    u.key_down(&Key::named(name))
}

pub fn key_with(u: &mut Ui, k: Key) -> bool {
    u.key_down(&k)
}

/// Parse "cmd+shift+a" style combos into a Key and press it.
pub fn combo(u: &mut Ui, s: &str) -> bool {
    let mut k = Key::default();
    let parts: Vec<&str> = s.split('+').collect();
    for p in &parts[..parts.len() - 1] {
        match *p {
            "cmd" | "meta" => k.meta = true,
            "ctrl" => k.ctrl = true,
            "alt" => k.alt = true,
            "shift" => k.shift = true,
            _ => {}
        }
    }
    k.name = parts[parts.len() - 1].to_string();
    u.key_down(&k)
}

pub fn type_text(u: &mut Ui, s: &str) {
    for r in s.chars() {
        u.char_input(r);
    }
}

pub fn click(u: &mut Ui, x: f32, y: f32) {
    u.pointer_down(x, y);
    u.pointer_up(x, y);
}

/// Click the centre of `w`'s bounds.
pub fn click_on(u: &mut Ui, w: WidgetId) {
    let b = u.bounds(w);
    click(u, b.x + b.w / 2.0, b.y + b.h / 2.0);
}

pub fn drag(u: &mut Ui, from: (f32, f32), to: (f32, f32)) {
    u.pointer_down(from.0, from.1);
    u.pointer_move(to.0, to.1);
    u.pointer_up(to.0, to.1);
}

pub fn tick_in(u: &Ui) -> Option<Duration> {
    u.tick_in()
}

pub fn selected_text(u: &Ui) -> String {
    u.selected_text()
}

/// Go `benchTree(rows)`: panel > scrollview > vstack of `rows` hstacks (4 rounded
/// panels with labels + a button per row). Returns the root widget id.
/// See `crate::bench::bench_tree` if you also need the first label id.
pub fn bench_tree(u: &mut Ui, rows: usize) -> WidgetId {
    crate::bench::bench_tree(u, rows).0
}
