//! Port of idle_walker.go: pixel-art creature renderer and autonomous tile-hopping walker.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use caution::{image, px, Node, A};
use parking_lot::Mutex;
use sb_core::idle_bean::{bean, CreatureDef, WalkPose};
use sb_core::signal::Timer;
use sb_core::sprite::{encode_png, sprite_palette};
use sb_core::Settings;

use crate::idle::{IdleRect, IdleScene, IdleStage};
use crate::look::theme_tokens_for;
use crate::view::View;

pub const WALK_PX: f64 = 3.0;
pub const WALK_PNG: usize = 6;
pub const WALK_INSET: f64 = 14.0;
pub const WALK_MOVES: usize = 8;

pub const WALK_AWAY: i32 = -3;
pub const WALK_FLOOR: i32 = -1;

// Simple lock-free xorshift64* PRNG (avoids adding `rand` to sb-ui/Cargo.toml).
static RNG_STATE: AtomicU64 = AtomicU64::new(0);

pub(crate) fn next_rand_u64() -> u64 {
    let mut cur = RNG_STATE.load(Ordering::Relaxed);
    loop {
        let mut x = if cur == 0 {
            let seed = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0x9e3779b97f4a7c15)
                ^ 0x517cc1b727220a95;
            if seed == 0 { 1 } else { seed }
        } else {
            cur
        };
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        match RNG_STATE.compare_exchange_weak(cur, x, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return x.wrapping_mul(0x2545F4914F6CDD1D),
            Err(actual) => cur = actual,
        }
    }
}

fn rand_int_n(n: usize) -> usize {
    if n <= 1 {
        return 0;
    }
    (next_rand_u64() as usize) % n
}

fn rand_f64() -> f64 {
    ((next_rand_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
}

fn walk_art_cache() -> &'static Mutex<HashMap<(Vec<u8>, &'static str, String), String>> {
    static CACHE: OnceLock<Mutex<HashMap<(Vec<u8>, &'static str, String), String>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn creature_w(c: &CreatureDef) -> f64 {
    c.cols as f64 * WALK_PX
}

pub fn creature_h(c: &CreatureDef) -> f64 {
    c.rows as f64 * WALK_PX
}

/// Port of Go `mirror` (sprite.go): horizontally mirrors ASCII sprite rows padded to max row width.
pub fn mirror(rows: &[String]) -> Vec<String> {
    let w = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    rows.iter()
        .map(|r| {
            let mut b = r.as_bytes().to_vec();
            b.resize(w, b' ');
            b.reverse();
            String::from_utf8(b).unwrap_or_default()
        })
        .collect()
}

/// Port of Go `shade`.
pub fn shade(c: [u8; 4], k: f64) -> [u8; 4] {
    [
        (c[0] as f64 * k) as u8,
        (c[1] as f64 * k) as u8,
        (c[2] as f64 * k) as u8,
        255,
    ]
}

/// Port of Go `pixelArt`: renders one creature frame to a cached PNG data URL.
pub fn pixel_art(set: &Settings, c: &CreatureDef, rows: &[String]) -> String {
    let tokens = theme_tokens_for(set, &set.theme);
    let (sig, mut cols) = sprite_palette(&tokens);
    let n_col = cols.get(&b'n').copied().unwrap_or([0, 0, 0, 255]);
    cols.insert(b'N', shade(n_col, 0.72));
    cols.insert(b'k', shade(n_col, 0.32));
    cols.insert(b'W', [0xf6, 0xf3, 0xec, 0xff]);

    let key = (sig, c.name, rows.join("\n"));
    let cache = walk_art_cache();
    if let Some(u) = cache.lock().get(&key) {
        return u.clone();
    }

    let w = c.cols * WALK_PNG;
    let h = c.rows * WALK_PNG;
    let mut rgba = vec![0u8; w * h * 4];
    for (y, row) in rows.iter().enumerate() {
        if y >= c.rows {
            break;
        }
        for (x, ch) in row.bytes().enumerate() {
            if x >= c.cols {
                break;
            }
            let Some(&col) = cols.get(&ch) else {
                continue;
            };
            for dy in 0..WALK_PNG {
                for dx in 0..WALK_PNG {
                    let o = ((y * WALK_PNG + dy) * w + (x * WALK_PNG + dx)) * 4;
                    rgba[o..o + 4].copy_from_slice(&col);
                }
            }
        }
    }
    let png_bytes = encode_png(w as u32, h as u32, &rgba);
    let url = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png_bytes)
    );
    cache.lock().insert(key, url.clone());
    url
}

/// Port of Go `(c *creature) art(set)`.
pub fn creature_art(set: &Settings, c: &CreatureDef) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (name, rows) in &c.side {
        out.insert(format!("{name}R"), pixel_art(set, c, rows));
        out.insert(format!("{name}L"), pixel_art(set, c, &mirror(rows)));
    }
    for (name, rows) in &c.front {
        out.insert((*name).to_string(), pixel_art(set, c, rows));
    }
    out
}

/// Port of Go `preloadWalker(v)`.
pub fn preload_walker(v: &View) {
    let Some(s) = &v.s else { return };
    let creatures = [bean()];
    let mut urls = Vec::new();
    for c in &creatures {
        for u in creature_art(&v.set, c).into_values() {
            urls.push(u);
        }
    }
    s.preload(urls);
}

/// Port of Go `walkable(spots, h)`.
pub fn walkable(spots: &[IdleRect], h: f64) -> Vec<IdleRect> {
    let mut out = Vec::new();
    for (i, a) in spots.iter().enumerate() {
        let mut clear = true;
        for (j, b) in spots.iter().enumerate() {
            if i != j
                && b.x < a.x + a.w
                && a.x < b.x + b.w
                && b.y < a.y
                && b.y + b.h > a.y - h - 4.0
            {
                clear = false;
            }
        }
        if clear {
            out.push(*a);
        }
    }
    out
}

#[derive(Clone, Debug)]
struct WalkStep {
    kind: &'static str,
    x: f64,
    y: f64,
    ax: f64,
    ay: f64,
    arc: f64,
    n: usize,
    i: usize,
    land: i32,
    fly: usize,
    pre: Vec<WalkPose>,
    post: Vec<WalkPose>,
    poses: Vec<WalkPose>,
    wait: Duration,
}

impl Default for WalkStep {
    fn default() -> Self {
        Self {
            kind: "",
            x: 0.0,
            y: 0.0,
            ax: 0.0,
            ay: 0.0,
            arc: 0.0,
            n: 0,
            i: 0,
            land: 0,
            fly: 0,
            pre: Vec::new(),
            post: Vec::new(),
            poses: Vec::new(),
            wait: Duration::ZERO,
        }
    }
}

struct WalkerInner {
    c: CreatureDef,
    st: IdleStage,
    img: Node,
    art: HashMap<String, String>,
    src: String,
    x: f64,
    y: f64,
    face: &'static str,
    on: i32,
    plan: Vec<WalkStep>,
    moves: usize,
    side: f64,
    gen: u64,
    timer: Option<Arc<Timer>>,
    sess: Option<caution::Session>,
}

/// Port of Go `walker` implementing `IdleScene`.
pub struct Walker {
    inner: Rc<RefCell<WalkerInner>>,
}

/// Port of Go `startCreature(c)(v, st)`.
pub fn start_creature(c: CreatureDef, v: &View, mut st: IdleStage) -> Box<dyn IdleScene> {
    st.spots = walkable(&st.spots, creature_h(&c));
    let art = creature_art(&v.set, &c);
    let initial = art.get("standR").cloned().unwrap_or_default();
    let img = image(initial).w(creature_w(&c)).h(creature_h(&c));
    let inner = Rc::new(RefCell::new(WalkerInner {
        c,
        st,
        img,
        art,
        src: String::new(),
        x: -1000.0,
        y: 0.0,
        face: "R",
        on: WALK_AWAY,
        plan: Vec::new(),
        moves: 0,
        side: 1.0,
        gen: 0,
        timer: None,
        sess: v.s.clone(),
    }));
    inner.borrow().place();
    Walker::run(&inner, 0);
    Box::new(Walker { inner })
}

impl IdleScene for Walker {
    fn node(&self) -> Node {
        self.inner.borrow().img.clone()
    }

    fn retint(&mut self, set: &Settings) {
        let mut w = self.inner.borrow_mut();
        w.art = creature_art(set, &w.c);
        w.src.clear();
    }

    fn stop(&mut self) {
        let mut w = self.inner.borrow_mut();
        w.gen += 1;
        if let Some(t) = w.timer.take() {
            t.stop();
        }
    }
}

impl Walker {
    fn run(rc: &Rc<RefCell<WalkerInner>>, gen: u64) {
        let (delay, sess) = {
            let mut w = rc.borrow_mut();
            if gen != w.gen {
                return;
            }
            let delay = w.step_once();
            (delay, w.sess.clone())
        };
        if let Some(s) = sess {
            let pinned = s.pin(Rc::downgrade(rc));
            let t = Timer::after(delay, move || {
                pinned.update(move |weak| {
                    if let Some(strong) = weak.upgrade() {
                        Walker::run(&strong, gen);
                    }
                });
            });
            let mut w = rc.borrow_mut();
            if gen == w.gen {
                w.timer = Some(t);
            } else {
                t.stop();
            }
        }
    }
}

impl WalkerInner {
    fn place(&self) {
        self.img.anchor(A {
            left: px((self.x - creature_w(&self.c) / 2.0).round()),
            top: px((self.y - creature_h(&self.c)).round()),
            ..A::default()
        });
    }

    fn show(&mut self, frame: &str) {
        let src = self.art.get(frame).cloned().unwrap_or_default();
        if src != self.src {
            self.src = src.clone();
            self.img.set_src(src);
        }
        self.place();
    }

    fn step_once(&mut self) -> Duration {
        if self.plan.is_empty() {
            self.plan = self.next_plan();
        }
        let mut delay = self.c.tick;
        let mut frame_to_show: Option<String> = None;
        let mut place_only = false;
        let done: bool;
        {
            let s = &mut self.plan[0];
            s.i += 1;
            match s.kind {
                "walk" => {
                    let dx = s.x - self.x;
                    if dx != 0.0 {
                        self.face = face_of(dx);
                    }
                    self.x += self.c.pace.min(dx.abs()).copysign(dx);
                    let f = format!(
                        "{}{}",
                        self.c.walk[(s.i / 2) % self.c.walk.len()],
                        self.face
                    );
                    if self.x == s.x {
                        frame_to_show = Some(format!("stand{}", self.face));
                        s.i = s.n;
                    } else {
                        frame_to_show = Some(f);
                    }
                }
                "hop" => {
                    let pre = pose_ticks(&s.pre);
                    if s.i <= pre {
                        if s.i == 1 && s.x != self.x {
                            self.face = face_of(s.x - self.x);
                        }
                        s.ax = self.x;
                        s.ay = self.y;
                        frame_to_show = Some(format!("{}{}", pose_at(&s.pre, s.i), self.face));
                    } else if s.i <= pre + s.fly {
                        let t = (s.i - pre) as f64 / s.fly as f64;
                        self.x = s.ax + (s.x - s.ax) * t;
                        self.y = s.ay + (s.y - s.ay) * t - s.arc * 4.0 * t * (1.0 - t);
                        let slope = ((s.y - s.ay) - s.arc * 4.0 * (1.0 - 2.0 * t))
                            / ((s.y - s.ay).abs() + 4.0 * s.arc + 1.0);
                        let f = if slope < -0.2 {
                            self.c.air[0]
                        } else if slope > 0.2 {
                            self.c.air[2]
                        } else {
                            self.c.air[1]
                        };
                        frame_to_show = Some(format!("{f}{}", self.face));
                    } else {
                        self.on = s.land;
                        self.x = s.x;
                        self.y = s.y;
                        frame_to_show =
                            Some(format!("{}{}", pose_at(&s.post, s.i - pre - s.fly), self.face));
                    }
                }
                "pose" => {
                    let mut at = s.i;
                    for p in &s.poses {
                        if at <= p.ticks as usize {
                            frame_to_show = Some(p.frame.clone());
                            break;
                        }
                        at -= p.ticks as usize;
                    }
                }
                "away" => {
                    self.on = WALK_AWAY;
                    self.x = -1000.0;
                    place_only = true;
                    delay = s.wait;
                }
                _ => {}
            }
            done = s.i >= s.n;
        }
        if let Some(f) = frame_to_show {
            self.show(&f);
        } else if place_only {
            self.place();
        }
        if done {
            self.plan.remove(0);
        }
        delay
    }

    fn span(&self, on: i32) -> (f64, f64, f64) {
        if on >= 0 {
            let t = self.st.spots[on as usize];
            return (t.x + WALK_INSET, t.x + t.w - WALK_INSET, t.y);
        }
        (20.0, self.st.w - 20.0, self.st.floor)
    }

    fn next_plan(&mut self) -> Vec<WalkStep> {
        if self.on == WALK_AWAY {
            return self.enter();
        }
        if self.moves >= WALK_MOVES {
            return self.leave();
        }
        self.moves += 1;
        let back = if self.face == "L" { "R" } else { "L" };
        let r = rand_int_n(10);
        if self.on == WALK_FLOOR && !self.st.spots.is_empty() && r >= 4 {
            let j = self.nearest();
            return self.hop_to(j);
        }
        let (lo, hi, _) = self.span(self.on);
        if r < 4 {
            return vec![WalkStep {
                kind: "walk",
                x: lo + rand_f64() * (hi - lo),
                n: usize::MAX,
                ..Default::default()
            }];
        }
        if r < 7 {
            let acts = (self.c.acts)(self.face, back);
            let chosen = acts[rand_int_n(acts.len())].clone();
            return vec![poses_step(chosen)];
        }
        if self.st.spots.len() > 1 {
            let j = self.nearest();
            return self.hop_to(j);
        }
        vec![WalkStep {
            kind: "walk",
            x: lo + rand_f64() * (hi - lo),
            n: usize::MAX,
            ..Default::default()
        }]
    }

    fn nearest(&self) -> usize {
        let mut cs: Vec<(usize, f64)> = Vec::new();
        for (i, t) in self.st.spots.iter().enumerate() {
            if i as i32 == self.on {
                continue;
            }
            let cx = t.x.max((t.x + t.w).min(self.x));
            cs.push((i, (cx - self.x).hypot(t.y - self.y)));
        }
        cs.sort_by(|a, b| a.1.total_cmp(&b.1));
        let k = cs.len().min(2);
        cs[rand_int_n(k)].0
    }

    fn hop_to(&self, j: usize) -> Vec<WalkStep> {
        let t = self.st.spots[j];
        let (tlo, thi) = (t.x + WALK_INSET, t.x + t.w - WALK_INSET);
        let (lo, hi, y) = self.span(self.on);
        let tx = tlo.max(thi.min(self.x));
        let edge = lo.max(hi.min(tx));
        let mut land = tx;
        if tx != edge {
            land += (12.0 + rand_f64() * 24.0).copysign(tx - edge);
        }
        land = tlo.max(thi.min(land));
        vec![
            WalkStep {
                kind: "walk",
                x: edge,
                n: usize::MAX,
                ..Default::default()
            },
            self.hop(edge, y, land, t.y, j as i32),
        ]
    }

    fn hop(&self, x0: f64, y0: f64, x1: f64, y1: f64, land: i32) -> WalkStep {
        let dist = (x1 - x0).hypot(y1 - y0);
        let mut arc = 14.0 + 0.15 * (x1 - x0).abs();
        if y1 > y0 {
            arc = 10.0;
        } else {
            arc += 0.5 * (y0 - y1);
        }
        let fly = ((dist / 14.0) as usize).clamp(6, 18);
        let pre = if y1 < y0 - 4.0 {
            self.c.hop_up.clone()
        } else {
            self.c.hop_down.clone()
        };
        let post = self.c.land.clone();
        let n = pose_ticks(&pre) + fly + pose_ticks(&post);
        WalkStep {
            kind: "hop",
            x: x1,
            y: y1,
            arc,
            fly,
            pre,
            post,
            n,
            land,
            ..Default::default()
        }
    }

    fn leave(&mut self) -> Vec<WalkStep> {
        let side = if self.x < self.st.w / 2.0 { -1.0 } else { 1.0 };
        let out = if side < 0.0 {
            -creature_w(&self.c)
        } else {
            self.st.w + creature_w(&self.c)
        };
        let mut steps = Vec::new();
        if self.on >= 0 {
            let (lo, hi, y) = self.span(self.on);
            let edge = if side < 0.0 { lo } else { hi };
            steps.push(WalkStep {
                kind: "walk",
                x: edge,
                n: usize::MAX,
                ..Default::default()
            });
            steps.push(self.hop(edge, y, edge + side * 30.0, self.st.floor, WALK_FLOOR));
        }
        self.side = side;
        self.moves = 0;
        steps.push(WalkStep {
            kind: "walk",
            x: out,
            n: usize::MAX,
            ..Default::default()
        });
        steps.push(WalkStep {
            kind: "away",
            n: 1,
            wait: Duration::from_millis(2000 + rand_int_n(2000) as u64),
            ..Default::default()
        });
        steps
    }

    fn enter(&mut self) -> Vec<WalkStep> {
        let side = -self.side;
        self.y = self.st.floor;
        self.on = WALK_FLOOR;
        let x = if side < 0.0 {
            self.x = -creature_w(&self.c);
            self.face = "R";
            40.0 + rand_f64() * 100.0
        } else {
            self.x = self.st.w + creature_w(&self.c);
            self.face = "L";
            self.st.w - 40.0 - rand_f64() * 100.0
        };
        vec![WalkStep {
            kind: "walk",
            x,
            n: usize::MAX,
            ..Default::default()
        }]
    }
}

fn face_of(dx: f64) -> &'static str {
    if dx < 0.0 {
        "L"
    } else {
        "R"
    }
}

fn poses_step(poses: Vec<WalkPose>) -> WalkStep {
    let n = pose_ticks(&poses);
    WalkStep {
        kind: "pose",
        n,
        poses,
        ..Default::default()
    }
}

pub fn pose_ticks(ps: &[WalkPose]) -> usize {
    ps.iter().map(|p| p.ticks as usize).sum()
}

pub fn pose_at(ps: &[WalkPose], mut i: usize) -> &str {
    for p in ps {
        if i <= p.ticks as usize {
            return &p.frame;
        }
        i -= p.ticks as usize;
    }
    ps.last().map(|p| p.frame.as_str()).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_pads_and_reverses_rows() {
        let rows = vec!["ab".to_string(), "1234".to_string()];
        assert_eq!(mirror(&rows), vec!["  ba".to_string(), "4321".to_string()]);
    }

    #[test]
    fn walkable_filters_covered_spots() {
        let top = IdleRect { x: 0.0, y: 100.0, w: 300.0, h: 100.0 };
        let too_close_below = IdleRect { x: 0.0, y: 210.0, w: 300.0, h: 100.0 };
        let plenty_of_room = IdleRect { x: 0.0, y: 260.0, w: 300.0, h: 100.0 };
        let got = walkable(&[top, too_close_below, plenty_of_room], 30.0);
        // top is clear; too_close_below has top.y+top.h = 200 > 210-30-4 = 176 -> blocked;
        // plenty_of_room has too_close_below.y+h = 310 > 260-34 = 226 -> blocked too!
        assert_eq!(got, vec![top]);

        let far = IdleRect { x: 400.0, y: 210.0, w: 300.0, h: 100.0 };
        assert_eq!(walkable(&[top, far], 30.0), vec![top, far]);
    }

    #[test]
    fn bean_art_encodes_png_data_urls_for_all_frames() {
        let b = bean();
        let art = creature_art(&Settings::default(), &b);
        assert!(art.contains_key("standR"));
        assert!(art.contains_key("standL"));
        assert!(art.contains_key("front"));
        assert!(art["standR"].starts_with("data:image/png;base64,"));
        assert_eq!(creature_w(&b), 45.0);
        assert_eq!(creature_h(&b), 30.0);
    }

    #[test]
    fn walker_builds_image_node_and_steps() {
        let dir = tempfile::tempdir().unwrap();
        let hub = sb_core::Hub::new(Default::default(), dir.path().join("s.json").to_str().unwrap());
        let vref = View::new(None, hub, false);
        let v = vref.borrow();
        let st = IdleStage {
            w: 1200.0,
            h: 800.0,
            floor: 760.0,
            spots: vec![IdleRect { x: 40.0, y: 200.0, w: 380.0, h: 138.0 }],
        };
        let mut scene = start_creature(bean(), &v, st);
        let n = scene.node();
        assert_eq!(n.prop_f64("width"), Some(45.0));
        assert_eq!(n.prop_f64("height"), Some(30.0));
        scene.retint(&Settings::default());
        scene.stop();
    }
}
