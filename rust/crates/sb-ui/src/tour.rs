//! Port of tour.go: first-run interactive guided tour with Bean creature animations,
//! spotlight cutout shader (`TOUR_FRAG`), bubble placement, sample hub, and step transitions.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine;
use caution::{button, glass, hstack, image, label, panel, px, shader, Align, Node, A, FX};
use parking_lot::Mutex;
use sb_core::idle_bean::{bean, CreatureDef};
use sb_core::signal::Signal;
use sb_core::sprite::{encode_png, sprite_palette};
use sb_core::{Agent, Hub, Meta, Settings, State};

use crate::look::{theme_tokens_for, token_rgb_for};
use crate::measure::{text_w, wrap_lines};
use crate::view::{fill, View, ViewRef, MOD_LABEL};

pub const TOUR_BUBBLE_W: f64 = 380.0;
pub const TOUR_PAD: f64 = 20.0;
pub const TOUR_LINE_H: f64 = 19.0;
pub const TOUR_BODY_PX: f64 = 13.0;
pub const TOUR_GAP: f64 = 16.0;
pub const TOUR_EDGE: f64 = 12.0;
pub const TOUR_CELL: f64 = 5.0;
pub const TOUR_RING: f64 = 6.0;
pub const TOUR_SETTLE: Duration = Duration::from_millis(180);
pub const TOUR_WAIT: Duration = Duration::from_millis(600);
pub const TOUR_BADGE: &str = "Sample sessions. Nothing here is real.";
pub const TOUR_FADE: Duration = Duration::from_millis(200);
pub const TOUR_DIP: Duration = Duration::from_millis(160);
pub const TOUR_LAND: Duration = Duration::from_millis(140);
pub const TOUR_FRAME: Duration = Duration::from_millis(16);
pub const TOUR_WALK_MAX: f64 = 170.0;
pub const TOUR_WALK_RISE: f64 = 30.0;
pub const TOUR_WALK_SPEED: f64 = 0.3;
pub const TOUR_STRIDE: Duration = Duration::from_millis(110);
pub const TOUR_DIM: f64 = 0.62;
pub const TOUR_DARK: f64 = 0.93;

const WALK_PNG: usize = 6;

pub const TOUR_FRAG: &str = "
float box(vec2 p, vec4 r) {
  vec2 c = r.xy + r.zw * 0.5;
  vec2 q = abs(p - c) - r.zw * 0.5 + vec2(10.0);
  return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - 10.0;
}
vec4 effect(vec2 uv) {
  vec2 p = uv * u_res;
  float d = 100000.0;
  if (n > 0.5) { d = min(d, box(p, vec4(ax, ay, aw, ah))); }
  if (n > 1.5) { d = min(d, box(p, vec4(bx, by, bw, bh))); }
  float dim = deep * smoothstep(-0.5, 0.5, d);
  float ring = n > 0.5 ? 1.0 - smoothstep(0.75, 1.75, abs(d)) : 0.0;
  vec3 col = mix(vec3(0.02, 0.03, 0.04), vec3(cr, cg, cb), ring);
  return vec4(col, max(dim, ring));
}";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TourRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

pub struct TourStep {
    pub title: &'static str,
    pub body: String,
    pub width: f64,
    pub pose: &'static str,
    pub place: &'static str,
    pub align: &'static str,
    pub anchor: i32,
    pub setup: Option<fn(&mut View)>,
    pub targets: Option<fn(&View) -> Vec<Node>>,
}

fn mod_key(k: &str) -> String {
    format!("{MOD_LABEL}{k}")
}

/// Port of Go `tourSteps()` (tour.go).
pub fn tour_steps() -> Vec<TourStep> {
    vec![
        TourStep {
            title: "Welcome to Switchboard",
            body: "Switchboard runs lots of coding agents at once. It isn't quite an editor or a chat app, so let me show you around. I'll use some made-up sessions.".into(),
            width: 0.0,
            pose: "sit",
            place: "center",
            align: "",
            anchor: 0,
            setup: None,
            targets: None,
        },
        TourStep {
            title: "The wall",
            body: "Every agent you start gets a tile here.".into(),
            width: 0.0,
            pose: "sit",
            place: "inside",
            align: "end",
            anchor: -1,
            setup: None,
            targets: Some(|sv| sv.field.clone().into_iter().collect()),
        },
        TourStep {
            title: "Sessions",
            body: "Each tile is one agent working in one folder. A glance tells you who's busy and who's stuck.".into(),
            width: 0.0,
            pose: "sit",
            place: "inside",
            align: "end",
            anchor: -1,
            setup: None,
            targets: Some(|sv| sv.section_nodes(&["work", "fail"])),
        },
        TourStep {
            title: "The dispatcher",
            body: format!(
                "Tell the dispatcher what you want and it starts and steers agents for you. {} gets you here.",
                mod_key("L")
            ),
            width: 0.0,
            pose: "stand",
            place: "above",
            align: "center",
            anchor: -1,
            setup: None,
            targets: Some(|sv| {
                let mut out = Vec::new();
                if let Some(n) = &sv.d_msg {
                    out.push(n.clone());
                }
                if let Some(n) = &sv.console {
                    out.push(n.clone());
                }
                out
            }),
        },
        TourStep {
            title: "Needs you",
            body: format!(
                "Agents wait here when they have a question or want permission. A allows, D denies, and {} jumps to the next one.",
                mod_key("J")
            ),
            width: 0.0,
            pose: "stand",
            place: "below",
            align: "start",
            anchor: 0,
            setup: None,
            targets: Some(|sv| {
                let mut out = sv.section_nodes(&["need"]);
                if let Some(n) = sv.stats.get("need") {
                    if let Some(p) = n.parent() {
                        out.push(p);
                    }
                }
                out
            }),
        },
        TourStep {
            title: "Questions",
            body: "When an agent asks you something, it looks like this. Pick an answer or write your own.".into(),
            width: 320.0,
            pose: "sit",
            place: "right",
            align: "center",
            anchor: 0,
            setup: Some(|sv| {
                if let Some(a) = sv.sample_agent("sso-callback") {
                    if let Some(h) = sv.hooks.focus.clone() {
                        h.show_focus(sv, &a);
                    }
                }
            }),
            targets: Some(dialog_target),
        },
        TourStep {
            title: "Goals",
            body: "Bigger jobs get split across several agents under one goal. Click it to see just that work.".into(),
            width: 0.0,
            pose: "sit",
            place: "below",
            align: "start",
            anchor: 0,
            setup: Some(|sv| {
                if let Some(h) = sv.hooks.wall.clone() {
                    h.filter_goal(sv, "Ship SSO");
                }
            }),
            targets: Some(|sv| {
                sv.goal_chips
                    .get("open|Ship SSO")
                    .map(|c| vec![c.node.clone()])
                    .unwrap_or_default()
            }),
        },
        TourStep {
            title: "Focus view",
            body: "Click a tile to open it. J and K flip between sessions, and Esc goes back.".into(),
            width: 0.0,
            pose: "sit",
            place: "right",
            align: "center",
            anchor: 0,
            setup: Some(|sv| {
                if let Some(a) = sv.sample_agent("billing-api") {
                    if let Some(h) = sv.hooks.focus.clone() {
                        h.show_focus(sv, &a);
                    }
                }
            }),
            targets: Some(|sv| {
                let mut out = Vec::new();
                if let Some(gp) = sv
                    .rail_list
                    .as_ref()
                    .and_then(|r| r.parent())
                    .and_then(|p| p.parent())
                {
                    out.push(gp);
                }
                if let Some(top) = sv.hooks.focus.as_ref().and_then(|h| h.focus_top(sv)) {
                    out.push(top);
                }
                out
            }),
        },
        TourStep {
            title: "Cleaning up",
            body: format!(
                "The broom puts away finished sessions. If you want one back, it's in {}.",
                mod_key("K")
            ),
            width: 0.0,
            pose: "sit",
            place: "below",
            align: "end",
            anchor: 0,
            setup: None,
            targets: Some(|sv| sv.clean_btn.clone().into_iter().collect()),
        },
        TourStep {
            title: "That's it",
            body: format!(
                "{} finds everything else, and ? lists the shortcuts.",
                mod_key("K")
            ),
            width: 0.0,
            pose: "curl",
            place: "right",
            align: "center",
            anchor: 0,
            setup: Some(|sv| {
                if let Some(h) = sv.hooks.settings.clone() {
                    h.open_palette(sv);
                }
            }),
            targets: Some(dialog_target),
        },
    ]
}

// ---------------------------------------------------------------- Pixel art rendering for Bean

static WALK_ART_CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn shade(c: [u8; 4], k: f64) -> [u8; 4] {
    [
        (c[0] as f64 * k) as u8,
        (c[1] as f64 * k) as u8,
        (c[2] as f64 * k) as u8,
        255,
    ]
}

/// Port of Go `mirror(rows)` (sprite.go).
pub fn mirror_rows(rows: &[String]) -> Vec<String> {
    rows.iter()
        .map(|r| r.chars().rev().collect())
        .collect()
}

/// Port of Go `pixelArt(set, c, rows)` (idle_walker.go).
pub fn pixel_art(set: &Settings, c: &CreatureDef, rows: &[String]) -> String {
    let toks = theme_tokens_for(set, &set.theme);
    let (sig_bytes, mut cols) = sprite_palette(&toks);
    if let Some(&base) = cols.get(&b'n') {
        cols.insert(b'N', shade(base, 0.72));
        cols.insert(b'k', shade(base, 0.32));
    }
    cols.insert(b'W', [0xf6, 0xf3, 0xec, 0xff]);
    let mut key = String::from_utf8_lossy(&sig_bytes).into_owned();
    key.push_str(c.name);
    for r in rows {
        key.push_str(r);
        key.push('\n');
    }
    let cache = WALK_ART_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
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
        for (x, &ch) in row.as_bytes().iter().enumerate() {
            if x >= c.cols {
                break;
            }
            let Some(&col) = cols.get(&ch) else { continue };
            for dy in 0..WALK_PNG {
                for dx in 0..WALK_PNG {
                    let idx = ((y * WALK_PNG + dy) * w + (x * WALK_PNG + dx)) * 4;
                    rgba[idx..idx + 4].copy_from_slice(&col);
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

pub fn creature_art(set: &Settings, c: &CreatureDef) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (&name, rows) in &c.side {
        out.insert(format!("{name}R"), pixel_art(set, c, rows));
        out.insert(format!("{name}L"), pixel_art(set, c, &mirror_rows(rows)));
    }
    for (&name, rows) in &c.front {
        out.insert(name.to_string(), pixel_art(set, c, rows));
    }
    out
}

pub fn no_z(rows: &[String]) -> Vec<String> {
    rows.iter().map(|r| r.replace('.', " ")).collect()
}

// ---------------------------------------------------------------- Tour state & geometry

pub struct TourZ {
    pub node: Node,
    pub age: i32,
    pub size: f64,
    pub sx: f64,
    pub sy: f64,
}

pub struct Tour {
    pub v: Weak<RefCell<View>>,
    pub me: Weak<RefCell<Tour>>,
    pub layer: Node,
    pub holder: Node,
    pub shade: Node,
    pub badge: Option<Node>,
    pub bubble: Option<Node>,
    pub bean_node: Node,
    pub next: Option<Node>,
    pub hub: Option<Arc<Hub>>,
    pub sv: Option<ViewRef>,
    pub steps: Vec<TourStep>,
    pub step: usize,
    pub gen: i64,
    pub art: HashMap<String, String>,
    pub pose: &'static str,
    pub face: &'static str,
    pub stop: Arc<Signal>,
    pub bubble_w: f64,
    pub bubble_h: f64,
    pub cur: Vec<TourRect>,
    pub deep: f64,
    pub bx: f64,
    pub by: f64,
    pub hopping: bool,
    pub zs: Vec<TourZ>,
    pub z_next: i32,
    pub z_count: i32,
}

const TOUR_SIT: [(&str, i32); 8] = [
    ("sit", 30),
    ("sitFlick", 4),
    ("sit", 22),
    ("sitBlink", 2),
    ("sit", 26),
    ("sitFlick", 4),
    ("sit", 12),
    ("sitBlink", 2),
];

pub fn ease(p: f64) -> f64 {
    p * p * (3.0 - 2.0 * p)
}

pub fn tour_dots(rs: &[TourRect]) -> Vec<TourRect> {
    rs.iter()
        .map(|r| TourRect {
            x: r.x + r.w / 2.0,
            y: r.y + r.h / 2.0,
            w: 0.0,
            h: 0.0,
        })
        .collect()
}

pub fn tour_lerp(a: &[TourRect], b: &[TourRect], p: f64) -> Vec<TourRect> {
    let n = a.len().max(b.len());
    if n == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(n);
    for k in 0..n {
        let r = a[k.min(a.len() - 1)];
        let s = b[k.min(b.len() - 1)];
        out.push(TourRect {
            x: r.x + (s.x - r.x) * p,
            y: r.y + (s.y - r.y) * p,
            w: r.w + (s.w - r.w) * p,
            h: r.h + (s.h - r.h) * p,
        });
    }
    out
}

pub fn tour_union(rs: &[TourRect]) -> TourRect {
    let mut u = rs[0];
    for &r in &rs[1..] {
        let x0 = u.x.min(r.x);
        let y0 = u.y.min(r.y);
        let x1 = (u.x + u.w).max(r.x + r.w);
        let y1 = (u.y + u.h).max(r.y + r.h);
        u = TourRect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        };
    }
    u
}

pub fn tour_overlap(a: TourRect, b: TourRect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

/// Port of Go `tourPlace(st, r, all, vw, vh, bw, bh, beanH)` (tour.go).
#[allow(clippy::too_many_arguments)]
pub fn tour_place(
    place: &str,
    align: &str,
    r: TourRect,
    all: &[TourRect],
    vw: f64,
    vh: f64,
    bw: f64,
    bh: f64,
    bean_h: f64,
) -> (f64, f64) {
    let along = |lo: f64, size: f64, span: f64| -> f64 {
        match align {
            "end" => lo + size - span,
            "center" => lo + (size - span) / 2.0,
            _ => lo,
        }
    };
    let clamp = |v: f64, lo: f64, hi: f64| -> f64 { lo.max(v.min(lo.max(hi))) };
    let try_place = |p: &str| -> Option<(f64, f64)> {
        let (x, y) = match p {
            "below" => (
                clamp(along(r.x, r.w, bw), TOUR_EDGE, vw - bw - TOUR_EDGE),
                r.y + r.h + TOUR_GAP + bean_h,
            ),
            "above" => (
                clamp(along(r.x, r.w, bw), TOUR_EDGE, vw - bw - TOUR_EDGE),
                r.y - TOUR_GAP - bh,
            ),
            "right" => (
                r.x + r.w + TOUR_GAP,
                clamp(along(r.y, r.h, bh), TOUR_EDGE + bean_h, vh - bh - TOUR_EDGE),
            ),
            "left" => (
                r.x - TOUR_GAP - bw,
                clamp(along(r.y, r.h, bh), TOUR_EDGE + bean_h, vh - bh - TOUR_EDGE),
            ),
            "inside" => {
                let x = clamp(
                    along(r.x + 24.0, r.w - 48.0, bw),
                    TOUR_EDGE,
                    vw - bw - TOUR_EDGE,
                );
                let y = clamp(r.y + r.h - bh - 24.0, TOUR_EDGE + bean_h, vh - bh - TOUR_EDGE);
                return Some((x, y));
            }
            _ => return None,
        };
        if x < TOUR_EDGE
            || x + bw > vw - TOUR_EDGE
            || y - bean_h < TOUR_EDGE
            || y + bh > vh - TOUR_EDGE
        {
            return None;
        }
        let box_ = TourRect {
            x,
            y: y - bean_h,
            w: bw,
            h: bh + bean_h,
        };
        for &o in all {
            if tour_overlap(box_, o) {
                return None;
            }
        }
        Some((x, y))
    };
    for p in [place, "below", "above", "right", "left", "inside"] {
        if let Some(pos) = try_place(p) {
            return pos;
        }
    }
    ((vw - bw) / 2.0, (vh - bh) / 2.0)
}

pub fn card_size(n: &Node) -> Option<(f64, f64)> {
    Some((n.prop_f64("cardWidth")?, n.prop_f64("cardHeight")?))
}

pub fn dialog_target(sv: &View) -> Vec<Node> {
    sv.dialog.clone().into_iter().collect()
}

fn tour_link(lbl: &str, f: impl Fn() + 'static) -> Node {
    panel()
        .w(text_w(lbl, 12.0, false) * 1.05 + 12.0)
        .h(30.0)
        .kids([
            label(lbl).font_size(12.0).color("$inkFaint").anchor(A {
                center_x: px(0.0),
                center_y: px(0.0),
                ..A::default()
            }),
            glass().anchor(fill()).on_pick(move |_, _, _| f()),
        ])
}

pub fn tour_frame_name(pose: &str, face: &str, mut tick: i32) -> String {
    match pose {
        "curl" => {
            let f = if (tick / 14) % 2 == 0 { "nap0" } else { "nap1" };
            return format!("{f}{face}");
        }
        "sit" => {}
        _ => return format!("{pose}{face}"),
    }
    let total: i32 = TOUR_SIT.iter().map(|(_, t)| *t).sum();
    tick %= total;
    for (frame, ticks) in TOUR_SIT {
        if tick < ticks {
            return format!("{frame}{face}");
        }
        tick -= ticks;
    }
    format!("sit{face}")
}

impl Tour {
    fn uniforms(&self, set: &Settings, vw: f64, vh: f64, rects: &[TourRect]) -> BTreeMap<String, f64> {
        let [cr, cg, cb] = token_rgb_for(set, "stNeed");
        let mut u = BTreeMap::from([
            ("n".into(), rects.len().min(2) as f64),
            ("cr".into(), cr),
            ("cg".into(), cg),
            ("cb".into(), cb),
            ("deep".into(), self.deep),
        ]);
        for (k, name) in [(0usize, "a"), (1usize, "b")] {
            let r = rects.get(k).copied().unwrap_or(TourRect {
                x: -100.0,
                y: -100.0,
                w: 0.0,
                h: 0.0,
            });
            let x0 = (r.x - TOUR_RING).max(2.0);
            let y0 = (r.y - TOUR_RING).max(2.0);
            let x1 = (r.x + r.w + TOUR_RING).min(vw - 2.0);
            let y1 = (r.y + r.h + TOUR_RING).min(vh - 2.0);
            u.insert(format!("{name}x"), x0);
            u.insert(format!("{name}y"), y0);
            u.insert(format!("{name}w"), (x1 - x0).max(0.0));
            u.insert(format!("{name}h"), (y1 - y0).max(0.0));
        }
        u
    }

    fn set_shade_uniforms(&self, v: &View, rects: &[TourRect]) {
        let (vw, vh) = v.s.as_ref().map(|s| s.viewport()).unwrap_or((1200.0, 800.0));
        self.shade.set_uniforms(self.uniforms(&v.set, vw, vh, rects));
    }

    fn place_bean(&self) {
        self.bean_node.anchor(A {
            left: px(self.bx),
            top: px(self.by),
            ..A::default()
        });
    }

    fn set_frame(&self, name: &str) {
        let key = if !name.is_empty() && !name.ends_with('R') && !name.ends_with('L') {
            format!("{name}{}", self.face)
        } else {
            name.to_string()
        };
        if let Some(src) = self.art.get(&key) {
            self.bean_node.set_src(src);
        }
    }

    fn frame(&self, tick: i32) -> String {
        tour_frame_name(self.pose, self.face, tick)
    }

    fn clear_zs(&mut self) {
        for z in self.zs.drain(..) {
            z.node.remove();
        }
    }

    fn drift_zs(&mut self, tick: i32) {
        if self.pose != "curl" {
            self.clear_zs();
            return;
        }
        if tick >= self.z_next {
            let sizes = [11.0, 14.0, 18.0];
            let size = sizes[(self.z_count as usize) % 3];
            let lbl = if size < 12.0 { "z" } else { "Z" };
            let (dir, mut x) = if self.face == "L" {
                (-1.0, self.bx + 6.0)
            } else {
                (1.0, self.bx + 15.0 * TOUR_CELL - 18.0)
            };
            x += dir * ((self.z_count % 3) as f64) * 9.0;
            let node = label(lbl)
                .font_size(size)
                .weight(700)
                .color("$inkDim")
                .fade_in(Duration::from_millis(300));
            self.layer.add(node.clone());
            self.zs.push(TourZ {
                node,
                age: 0,
                size,
                sx: x,
                sy: self.by + 4.0 * TOUR_CELL,
            });
            self.z_count += 1;
            self.z_next = if self.z_count % 3 == 0 {
                tick + 22
            } else {
                tick + 8
            };
        }
        let dir = if self.face == "L" { -1.0 } else { 1.0 };
        self.zs.retain_mut(|z| {
            z.age += 1;
            let rise = z.age as f64 * 2.4;
            z.node.anchor(A {
                left: px(z.sx + dir * z.age as f64 * 0.5),
                top: px(z.sy - rise - z.size),
                ..A::default()
            });
            if z.age == 20 {
                z.node.fade_out(Duration::from_millis(400));
                true
            } else {
                z.age <= 26
            }
        });
    }

    fn draw_badge(&mut self, v: &View, on: bool) {
        if on == self.badge.is_some() {
            return;
        }
        if !on {
            if let Some(b) = self.badge.take() {
                b.remove();
            }
            return;
        }
        let w = text_w(TOUR_BADGE, 12.0, false) * 1.05 + 28.0;
        let b = panel()
            .w(w)
            .h(26.0)
            .radius(13.0)
            .bg("$stNeed")
            .fade_in(TOUR_FADE)
            .anchor(A {
                center_x: px(0.0),
                top: px(v.header_h(false) + 8.0),
                ..A::default()
            })
            .kids([label(TOUR_BADGE)
                .font_size(12.0)
                .weight(600)
                .color("$bg")
                .anchor(A {
                    center_x: px(0.0),
                    center_y: px(0.0),
                    ..A::default()
                })]);
        self.layer.add(b.clone());
        self.badge = Some(b);
    }

    fn draw_bubble(&mut self, step_idx: usize) {
        let st = &self.steps[step_idx];
        let w = if st.width > 0.0 {
            st.width
        } else {
            TOUR_BUBBLE_W
        };
        let lines = wrap_lines(&st.body, TOUR_BODY_PX, (w - 2.0 * TOUR_PAD) * 1.12);
        let mut kids = vec![label(st.title)
            .font_size(15.0)
            .weight(650)
            .color("$ink")
            .anchor(A {
                left: px(TOUR_PAD),
                top: px(18.0),
                ..A::default()
            })];
        let mut y = 18.0 + 30.0;
        for l in &lines {
            kids.push(
                label(l)
                    .font_size(TOUR_BODY_PX)
                    .color("$inkDim")
                    .anchor(A {
                        left: px(TOUR_PAD),
                        top: px(y),
                        ..A::default()
                    }),
            );
            y += TOUR_LINE_H;
        }
        y += 14.0;
        let first = self.step == 0;
        let last = self.step + 1 == self.steps.len();
        let me_end = self.me.clone();
        let end_cb = move || {
            if let Some(t) = me_end.upgrade() {
                Tour::end(t);
            }
        };
        let mut buttons = Vec::new();
        let next_btn = if first {
            buttons.push(button("Not now").on_click(end_cb));
            let me = self.me.clone();
            button("Show me around").primary().on_click(move || {
                if let Some(t) = me.upgrade() {
                    Tour::go_to(t, 1);
                }
            })
        } else if last {
            let prev = self.step - 1;
            let me = self.me.clone();
            buttons.push(button("Back").on_click(move || {
                if let Some(t) = me.upgrade() {
                    Tour::go_to(t, prev as isize);
                }
            }));
            button("Done").primary().on_click(end_cb)
        } else {
            let prev = self.step - 1;
            let next = self.step + 1;
            let me_b = self.me.clone();
            let me_n = self.me.clone();
            buttons.push(tour_link("Skip tour", end_cb));
            buttons.push(button("Back").on_click(move || {
                if let Some(t) = me_b.upgrade() {
                    Tour::go_to(t, prev as isize);
                }
            }));
            button("Next").primary().on_click(move || {
                if let Some(t) = me_n.upgrade() {
                    Tour::go_to(t, next as isize);
                }
            })
        };
        buttons.push(next_btn.clone());
        self.next = Some(next_btn);
        if !first {
            kids.push(
                label(format!("{} of {}", self.step + 1, self.steps.len()))
                    .font_size(12.0)
                    .color("$inkFaint")
                    .anchor(A {
                        left: px(TOUR_PAD),
                        top: px(y + 8.0),
                        ..A::default()
                    }),
            );
        }
        kids.push(
            hstack()
                .gap(8.0)
                .align(Align::Center)
                .anchor(A {
                    right: px(TOUR_PAD),
                    top: px(y),
                    ..A::default()
                })
                .kids(buttons),
        );
        let h = y + 30.0 + 18.0;
        self.bubble_w = w;
        self.bubble_h = h;
        self.pose = st.pose;
        self.bubble = Some(
            panel()
                .w(w)
                .h(h)
                .radius(14.0)
                .bg("$panel")
                .border("$edge", 1.0)
                .shadow(24.0, 0.0, 8.0, "#00000066")
                .kids(kids),
        );
    }

    fn place_bubble(&self, v: &View, step_idx: usize, rects: &[TourRect]) -> (f64, f64) {
        let (vw, vh) = v.s.as_ref().map(|s| s.viewport()).unwrap_or((1200.0, 800.0));
        let (bw, bh) = (self.bubble_w, self.bubble_h);
        let bean_h = 10.0 * TOUR_CELL;
        if rects.is_empty() {
            return ((vw - bw) / 2.0, (vh - bh) / 2.0);
        }
        let st = &self.steps[step_idx];
        let r = if st.anchor >= 0 && (st.anchor as usize) < rects.len() {
            rects[st.anchor as usize]
        } else {
            tour_union(rects)
        };
        let mut avoid = rects.to_vec();
        if self.badge.is_some() {
            let badge_w = text_w(TOUR_BADGE, 12.0, false) * 1.05 + 28.0;
            avoid.push(TourRect {
                x: (vw - badge_w) / 2.0,
                y: v.header_h(false) + 8.0,
                w: badge_w,
                h: 26.0,
            });
        }
        tour_place(st.place, st.align, r, &avoid, vw, vh, bw, bh, bean_h)
    }

    fn ensure_sample(&mut self, v: &View) {
        if self.sv.is_some() {
            return;
        }
        let hub = sample_hub(&v.set);
        let sv = View::new(v.s.clone(), hub.clone(), v.native);
        {
            let mut sb = sv.borrow_mut();
            sb.sample = true;
            let built = sb.build().anchor(fill());
            self.holder.add(built);
        }
        self.hub = Some(hub);
        self.sv = Some(sv);
    }

    pub fn end(t_rc: Rc<RefCell<Tour>>) {
        let (v_opt, layer, stop) = {
            let mut t = t_rc.borrow_mut();
            let v_opt = t.v.upgrade();
            if let Some(v) = &v_opt {
                if !v.borrow().tour.ptr_eq(&t_rc) {
                    return;
                }
                v.borrow_mut().tour.clear();
            }
            t.stop.close();
            t.gen += 1;
            t.clear_zs();
            (v_opt, t.layer.clone(), t.stop.clone())
        };
        let _ = stop;
        layer.fade_out(TOUR_FADE);
        if let Some(v) = v_opt {
            let later = v.borrow().later();
            if let Some(later) = later {
                let layer_rm = layer.clone();
                later(2 * TOUR_FADE, Box::new(move || layer_rm.remove()));
            } else {
                layer.remove();
            }
            let mut vb = v.borrow_mut();
            if let Some(h) = vb.hooks.focus.clone() {
                h.close_focus(&mut vb);
            }
            vb.focus_command();
            if let Some(h) = vb.hooks.wall.clone() {
                h.sync_idle(&mut vb);
            }
            let hub = vb.hub.clone();
            std::thread::spawn(move || hub.save());
        }
    }

    pub fn go_to(t_rc: Rc<RefCell<Tour>>, i: isize) {
        if i < 0 {
            return;
        }
        let len = t_rc.borrow().steps.len() as isize;
        if i >= len {
            Tour::end(t_rc);
            return;
        }
        Tour::show(t_rc, i as usize, true);
    }

    pub fn show(t_rc: Rc<RefCell<Tour>>, i: usize, smooth: bool) {
        let (gen, needs_dip, v_rc) = {
            let mut t = t_rc.borrow_mut();
            t.step = i;
            t.gen += 1;
            let gen = t.gen;
            let Some(v_rc) = t.v.upgrade() else {
                return;
            };
            if let Some(old) = t.bubble.take() {
                if smooth {
                    old.fade_out(TOUR_FADE);
                    if let Some(later) = v_rc.borrow().later() {
                        later(2 * TOUR_FADE, Box::new(move || old.remove()));
                    } else {
                        old.remove();
                    }
                } else {
                    old.remove();
                }
            }
            let needs_dip = smooth && t.bean_node.parent().is_some();
            (gen, needs_dip, v_rc)
        };

        let run_setup = {
            let t_rc = t_rc.clone();
            let v_rc = v_rc.clone();
            move || {
                let (has_targets, has_sv) = {
                    let mut t = t_rc.borrow_mut();
                    if gen != t.gen {
                        return;
                    }
                    if i > 0 {
                        let vb = v_rc.borrow();
                        t.ensure_sample(&vb);
                        drop(vb);
                        if let Some(sv) = t.sv.clone() {
                            let mut svb = sv.borrow_mut();
                            svb.close_dialog();
                            if let Some(h) = svb.hooks.focus.clone() {
                                h.close_focus(&mut svb);
                            }
                            if !svb.goal.is_empty() {
                                let g = svb.goal.clone();
                                if let Some(h) = svb.hooks.wall.clone() {
                                    h.filter_goal(&mut svb, &g);
                                }
                            }
                            if let Some(setup_fn) = t.steps[i].setup {
                                setup_fn(&mut svb);
                            }
                        }
                    }
                    let vb = v_rc.borrow();
                    let has_sv = t.sv.is_some();
                    t.draw_badge(&vb, has_sv);
                    t.draw_bubble(i);
                    (t.steps[i].targets.is_some(), has_sv)
                };
                if !has_targets || !has_sv {
                    Tour::arrive(t_rc.clone(), i, Vec::new(), gen, smooth);
                    return;
                }
                if let Some(later) = v_rc.borrow().later() {
                    let t2 = t_rc.clone();
                    let v2 = v_rc.clone();
                    later(
                        TOUR_SETTLE,
                        Box::new(move || {
                            if t2.borrow().gen == gen && v2.borrow().tour.ptr_eq(&t2) {
                                Tour::measure(t2, i, gen, smooth);
                            }
                        }),
                    );
                } else {
                    Tour::measure(t_rc, i, gen, smooth);
                }
            }
        };

        if !needs_dip {
            run_setup();
            return;
        }
        let from = {
            let mut t = t_rc.borrow_mut();
            t.hopping = true;
            t.set_frame("crouch");
            t.deep
        };
        let t_step = t_rc.clone();
        let v_step = v_rc.clone();
        Tour::tween(
            t_rc,
            gen,
            TOUR_DIP,
            Box::new(move |p| {
                let mut t = t_step.borrow_mut();
                t.deep = from + (TOUR_DARK - from) * ease(p);
                let cur = t.cur.clone();
                t.set_shade_uniforms(&v_step.borrow(), &cur);
            }),
            Some(Box::new(run_setup)),
        );
    }

    fn measure(t_rc: Rc<RefCell<Tour>>, step_idx: usize, gen: i64, smooth: bool) {
        let (nodes, v_rc) = {
            let t = t_rc.borrow();
            let Some(v_rc) = t.v.upgrade() else { return };
            let Some(sv) = t.sv.clone() else { return };
            let nodes = t.steps[step_idx]
                .targets
                .map(|f| f(&sv.borrow()))
                .unwrap_or_default();
            (nodes, v_rc)
        };
        let state = Rc::new(RefCell::new((
            vec![TourRect::default(); nodes.len()],
            vec![false; nodes.len()],
            nodes.len() as isize,
            false,
        )));
        let finish = {
            let state = state.clone();
            let t_rc = t_rc.clone();
            let v_rc = v_rc.clone();
            Rc::new(move || {
                let out = {
                    let mut st = state.borrow_mut();
                    if st.3 || gen != t_rc.borrow().gen || !v_rc.borrow().tour.ptr_eq(&t_rc) {
                        return;
                    }
                    st.3 = true;
                    let mut out = Vec::new();
                    for (k, &ok) in st.1.iter().enumerate() {
                        if ok && st.0[k].w > 0.0 && st.0[k].h > 0.0 {
                            out.push(st.0[k]);
                        }
                    }
                    out
                };
                Tour::arrive(t_rc.clone(), step_idx, out, gen, smooth);
            })
        };
        for (k, n) in nodes.iter().enumerate() {
            let n2 = n.clone();
            let state2 = state.clone();
            let fin2 = finish.clone();
            n.bounds(move |mut x, mut y, mut w, mut h| {
                if let Some((dw, dh)) = card_size(&n2) {
                    x += (w - dw) / 2.0;
                    y += (h - dh) / 2.0;
                    w = dw;
                    h = dh;
                }
                let done = {
                    let mut st = state2.borrow_mut();
                    st.0[k] = TourRect { x, y, w, h };
                    st.1[k] = true;
                    st.2 -= 1;
                    st.2 <= 0
                };
                if done {
                    fin2();
                }
            });
        }
        if state.borrow().2 <= 0 {
            finish();
        }
        let later = v_rc.borrow().later();
        if let Some(later) = later {
            let fin = finish.clone();
            later(TOUR_WAIT, Box::new(move || fin()));
        }
    }

    fn arrive(
        t_rc: Rc<RefCell<Tour>>,
        step_idx: usize,
        rects: Vec<TourRect>,
        gen: i64,
        smooth: bool,
    ) {
        let Some(v_rc) = t_rc.borrow().v.upgrade() else {
            return;
        };
        let (tx, ty, bubble, first_paint) = {
            let t = t_rc.borrow();
            let vb = v_rc.borrow();
            let (x, y) = t.place_bubble(&vb, step_idx, &rects);
            let (bean_w, bean_h) = (15.0 * TOUR_CELL, 10.0 * TOUR_CELL);
            let tx = x + t.bubble_w - 24.0 - bean_w;
            let ty = y - bean_h + 1.0;
            let bubble = t
                .bubble
                .clone()
                .map(|b| b.anchor(A { left: px(x), top: px(y), ..A::default() }));
            let first_paint = !smooth || t.bean_node.parent().is_none();
            (tx, ty, bubble, first_paint)
        };
        let show = {
            let t_rc = t_rc.clone();
            let bubble = bubble.clone();
            Rc::new(move || {
                let t = t_rc.borrow();
                if gen == t.gen {
                    if let Some(b) = &bubble {
                        if b.parent().is_none() {
                            t.layer.add(b.fade_in(TOUR_FADE));
                            if let Some(next) = &t.next {
                                next.focus();
                            }
                        }
                    }
                }
            })
        };
        if first_paint {
            {
                let mut t = t_rc.borrow_mut();
                t.cur = rects.clone();
                t.deep = TOUR_DIM;
                t.set_shade_uniforms(&v_rc.borrow(), &rects);
                t.bx = tx;
                t.by = ty;
                t.place_bean();
                if t.bean_node.parent().is_none() {
                    t.layer.add(t.bean_node.clone());
                }
                t.hopping = false;
                let f = t.frame(0);
                t.set_frame(&f);
            }
            if smooth {
                let t_step = t_rc.clone();
                let v_step = v_rc.clone();
                Tour::tween(
                    t_rc.clone(),
                    gen,
                    TOUR_FADE,
                    Box::new(move |p| {
                        let mut t = t_step.borrow_mut();
                        t.deep = TOUR_DIM * ease(p);
                        let cur = t.cur.clone();
                        t.set_shade_uniforms(&v_step.borrow(), &cur);
                    }),
                    None,
                );
            }
            show();
            return;
        }
        let (from, deep, to, x0, y0) = {
            let mut t = t_rc.borrow_mut();
            let mut from = t.cur.clone();
            let deep = t.deep;
            let mut to = rects.clone();
            if from.is_empty() {
                from = tour_dots(&to);
            }
            if to.is_empty() {
                to = tour_dots(&from);
            }
            let (x0, y0) = (t.bx, t.by);
            if tx < x0 - 1.0 {
                t.face = "L";
            } else if tx > x0 + 1.0 {
                t.face = "R";
            }
            (from, deep, to, x0, y0)
        };
        let dist = (tx - x0).hypot(ty - y0);
        let lift = (40.0 + dist * 0.25).min(180.0);
        if dist < TOUR_WALK_MAX && (ty - y0).abs() < TOUR_WALK_RISE {
            let d = Duration::from_millis((dist / TOUR_WALK_SPEED).max(260.0) as u64);
            let t_s = t_rc.clone();
            let v_s = v_rc.clone();
            let show_s = show.clone();
            let t_done = t_rc.clone();
            let v_done = v_rc.clone();
            let rects_done = rects.clone();
            let show_done = show.clone();
            Tour::tween(
                t_rc,
                gen,
                d,
                Box::new(move |p| {
                    let e = ease(p);
                    let mut t = t_s.borrow_mut();
                    t.cur = tour_lerp(&from, &to, e);
                    t.deep = deep + (TOUR_DIM - deep) * e;
                    let cur = t.cur.clone();
                    t.set_shade_uniforms(&v_s.borrow(), &cur);
                    t.bx = x0 + (tx - x0) * p;
                    t.by = y0 + (ty - y0) * p;
                    t.place_bean();
                    let idx = ((p * d.as_secs_f64() / TOUR_STRIDE.as_secs_f64()) as usize) % 4;
                    t.set_frame(&format!("walk{idx}"));
                    drop(t);
                    if p >= 0.55 {
                        show_s();
                    }
                }),
                Some(Box::new(move || {
                    {
                        let mut t = t_done.borrow_mut();
                        t.cur = rects_done.clone();
                        t.set_shade_uniforms(&v_done.borrow(), &rects_done);
                        if gen == t.gen {
                            t.hopping = false;
                            let f = t.frame(0);
                            t.set_frame(&f);
                        }
                    }
                    show_done();
                })),
            );
            return;
        }
        let d = Duration::from_millis((380.0 + dist * 0.6).min(820.0) as u64);
        t_rc.borrow().set_frame("launch");
        let t_s = t_rc.clone();
        let v_s = v_rc.clone();
        let show_s = show.clone();
        let t_done = t_rc.clone();
        let v_done = v_rc.clone();
        let rects_done = rects.clone();
        let show_done = show.clone();
        Tour::tween(
            t_rc,
            gen,
            d,
            Box::new(move |p| {
                let e = ease(p);
                let mut t = t_s.borrow_mut();
                t.cur = tour_lerp(&from, &to, e);
                t.deep = deep + (TOUR_DIM - deep) * e;
                let cur = t.cur.clone();
                t.set_shade_uniforms(&v_s.borrow(), &cur);
                t.bx = x0 + (tx - x0) * p;
                t.by = y0 + (ty - y0) * p - lift * 4.0 * p * (1.0 - p);
                t.place_bean();
                let frame = if p < 0.15 {
                    "launch"
                } else if p < 0.45 {
                    "rise"
                } else if p < 0.6 {
                    "level"
                } else {
                    "fall"
                };
                t.set_frame(frame);
                drop(t);
                if p >= 0.55 {
                    show_s();
                }
            }),
            Some(Box::new(move || {
                {
                    let mut t = t_done.borrow_mut();
                    t.cur = rects_done.clone();
                    t.set_shade_uniforms(&v_done.borrow(), &rects_done);
                    t.set_frame("crouch");
                }
                show_done();
                if let Some(later) = v_done.borrow().later() {
                    let t_land = t_done.clone();
                    later(
                        TOUR_LAND,
                        Box::new(move || {
                            let mut t = t_land.borrow_mut();
                            if gen == t.gen {
                                t.hopping = false;
                                let f = t.frame(0);
                                t.set_frame(&f);
                            }
                        }),
                    );
                }
            })),
        );
    }

    fn tween(
        t_rc: Rc<RefCell<Tour>>,
        gen: i64,
        d: Duration,
        step: Box<dyn FnMut(f64)>,
        done: Option<Box<dyn FnOnce()>>,
    ) {
        let Some(v_rc) = t_rc.borrow().v.upgrade() else {
            return;
        };
        let Some(sess) = v_rc.borrow().s.clone() else {
            return;
        };
        let stop = t_rc.borrow().stop.clone();
        let fin = Arc::new(Signal::new());
        let fin_bg = fin.clone();
        let sess_done = sess.done();
        let start = Instant::now();
        struct State {
            t: Rc<RefCell<Tour>>,
            v: ViewRef,
            step: Box<dyn FnMut(f64)>,
            done: Option<Box<dyn FnOnce()>>,
            over: bool,
        }
        let pinned = sess.pin(RefCell::new(State {
            t: t_rc,
            v: v_rc,
            step,
            done,
            over: false,
        }));
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(TOUR_FRAME);
                if stop.is_closed() || fin_bg.is_closed() || sess_done.is_done() {
                    return;
                }
                let fin_cb = fin_bg.clone();
                pinned.update(move |cell| {
                    let mut st = cell.borrow_mut();
                    if st.over {
                        return;
                    }
                    if gen != st.t.borrow().gen || !st.v.borrow().tour.ptr_eq(&st.t) {
                        st.over = true;
                        fin_cb.close();
                        return;
                    }
                    let p = (start.elapsed().as_secs_f64() / d.as_secs_f64()).min(1.0);
                    (st.step)(p);
                    if p >= 1.0 {
                        st.over = true;
                        fin_cb.close();
                        if let Some(f) = st.done.take() {
                            drop(st);
                            f();
                        }
                    }
                });
            }
        });
    }
}

/// Port of Go `sampleHub(set)` (tour.go): lightweight in-memory sample hub for the tour.
pub fn sample_hub(set: &Settings) -> Arc<Hub> {
    let h = Hub::new(
        BTreeMap::from([
            ("claude".into(), "true".into()),
            ("codex".into(), "true".into()),
            ("gemini".into(), "true".into()),
        ]),
        "",
    );
    h.sample.store(true, Ordering::SeqCst);
    {
        let mut i = h.mu.lock();
        i.settings = Settings {
            theme: set.theme.clone(),
            themes: set.themes.clone(),
            theme_looks: set.theme_looks.clone(),
            mode: "default".into(),
            idle_off: true,
            sidebar_w: set.sidebar_w,
            ..Default::default()
        };
    }
    let samples = [
        ("sso-callback", "claude", "/acme/web", "Ship SSO", State::NeedsYou),
        ("fix-login-redirect", "claude", "/acme/web", "Ship SSO", State::Working),
        ("billing-api", "codex", "/acme/api", "", State::Working),
        ("invoice-pdf", "gemini", "/acme/api", "", State::Working),
        ("sso-docs", "claude", "/acme/docs", "Ship SSO", State::Working),
    ];
    for (title, provider, cwd, goal, state) in samples {
        let a = Agent::new(
            Arc::downgrade(&h),
            Meta {
                id: sb_core::agent::new_id(),
                title: title.into(),
                provider: provider.into(),
                cwd: cwd.into(),
                goal: goal.into(),
                mode: "default".into(),
                ..Default::default()
            },
        );
        a.mu.lock().state = state;
        h.mu.lock().agents.push(a);
    }
    h
}

impl View {
    /// Port of Go `(v *View) sectionNodes(keys...)` (tour.go).
    pub fn section_nodes(&self, keys: &[&str]) -> Vec<Node> {
        let mut out = Vec::new();
        for &k in keys {
            for s in &self.sections {
                if s.key == k && s.shown && s.node.parent().is_some() {
                    out.push(s.node.clone());
                }
            }
        }
        out
    }

    /// Port of Go `(v *View) sampleAgent(title)` (tour.go).
    pub fn sample_agent(&self, title: &str) -> Option<Arc<Agent>> {
        self.hub
            .agents()
            .into_iter()
            .find(|a| a.snapshot().meta.title == title)
    }

    /// Port of Go `(v *View) startTour()` (tour.go).
    pub fn start_tour(&mut self) {
        if self.tour.is_some() || self.sample {
            return;
        }
        self.close_dialog();
        let b = bean();
        let mut art = creature_art(&self.set, &b);
        for (nap_k, curl_k) in [("nap0", "curl0"), ("nap1", "curl1")] {
            if let Some(rows) = b.side.get(curl_k) {
                let clean = no_z(rows);
                art.insert(format!("{nap_k}R"), pixel_art(&self.set, &b, &clean));
                art.insert(
                    format!("{nap_k}L"),
                    pixel_art(&self.set, &b, &mirror_rows(&clean)),
                );
            }
        }
        if let Some(s) = &self.s {
            s.preload(art.values().cloned());
        }
        let holder = panel().anchor(fill());
        let (vw, vh) = self
            .s
            .as_ref()
            .map(|s| s.viewport())
            .unwrap_or((1200.0, 800.0));
        let [cr, cg, cb] = token_rgb_for(&self.set, "stNeed");
        let shade = shader(FX::new(TOUR_FRAG).uniforms([
            ("n", 0.0),
            ("cr", cr),
            ("cg", cg),
            ("cb", cb),
            ("deep", 0.0),
            ("ax", 2.0),
            ("ay", 2.0),
            ("aw", 0.0),
            ("ah", 0.0),
            ("bx", 2.0),
            ("by", 2.0),
            ("bw", 0.0),
            ("bh", 0.0),
        ]))
        .anchor(fill());
        let _ = (vw, vh);
        let bean_node = image("")
            .w(15.0 * TOUR_CELL)
            .h(10.0 * TOUR_CELL)
            .fade_in(TOUR_FADE);
        let layer = panel().anchor(fill()).kids([
            holder.clone(),
            shade.clone(),
            glass().anchor(fill()).on_pick(|_, _, _| {}),
        ]);
        let stop = Arc::new(Signal::new());
        let v_weak = self.weak();
        let t_rc = Rc::new_cyclic(|me| {
            RefCell::new(Tour {
                v: v_weak,
                me: me.clone(),
                layer: layer.clone(),
                holder,
                shade,
                badge: None,
                bubble: None,
                bean_node,
                next: None,
                hub: None,
                sv: None,
                steps: tour_steps(),
                step: 0,
                gen: 0,
                art,
                pose: "sit",
                face: "R",
                stop: stop.clone(),
                bubble_w: 0.0,
                bubble_h: 0.0,
                cur: Vec::new(),
                deep: 0.0,
                bx: 0.0,
                by: 0.0,
                hopping: false,
                zs: Vec::new(),
                z_next: 0,
                z_count: 0,
            })
        });
        self.tour.set_rc(t_rc.clone());
        if let Some(top) = &self.top {
            top.add(layer);
        }
        if let Some(h) = self.hooks.wall.clone() {
            h.sync_idle(self);
        }
        // Spawn Bean animation ticker
        if let Some(sess) = self.s.clone() {
            let sess_done = sess.done();
            let tick_dur = b.tick;
            let pinned_t = sess.pin((t_rc.clone(), self.rc()));
            std::thread::spawn(move || {
                let mut tick = 0i32;
                loop {
                    std::thread::sleep(tick_dur);
                    if stop.is_closed() || sess_done.is_done() {
                        return;
                    }
                    tick += 1;
                    let tk = tick;
                    pinned_t.update(move |(t_rc, v_rc)| {
                        let mut t = t_rc.borrow_mut();
                        if !v_rc.borrow().tour.ptr_eq(t_rc) || t.hopping {
                            t.clear_zs();
                            return;
                        }
                        let f = t.frame(tk);
                        t.set_frame(&f);
                        t.drift_zs(tk);
                    });
                }
            });
        }
        // Defer first step show so self.borrow_mut() is released first if needed
        let t_show = t_rc.clone();
        self.defer(move |_| Tour::show(t_show, 0, true));
    }

    /// Port of Go `(t *tour) resized(w, h)` (tour.go).
    pub fn tour_resized(&mut self, w: f64, h: f64) {
        if let Some(t_rc) = self.tour.get::<Tour>() {
            let step = {
                let t = t_rc.borrow();
                if let Some(sv) = &t.sv {
                    sv.borrow_mut().resized(w, h);
                }
                t.step
            };
            Tour::show(t_rc, step, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tour_geometry_and_steps() {
        assert_eq!(tour_steps().len(), 10);
        let a = TourRect { x: 10.0, y: 20.0, w: 100.0, h: 40.0 };
        let b = TourRect { x: 50.0, y: 10.0, w: 80.0, h: 90.0 };
        let u = tour_union(&[a, b]);
        assert_eq!(u, TourRect { x: 10.0, y: 10.0, w: 120.0, h: 90.0 });
        assert!(tour_overlap(a, b));
        assert!(!tour_overlap(a, TourRect { x: 200.0, y: 200.0, w: 10.0, h: 10.0 }));

        let mid = tour_lerp(&[a], &[b], 0.5);
        assert_eq!(mid[0], TourRect { x: 30.0, y: 15.0, w: 90.0, h: 65.0 });
        assert_eq!(tour_frame_name("curl", "R", 0), "nap0R");
        assert_eq!(tour_frame_name("curl", "L", 14), "nap1L");
        assert_eq!(tour_frame_name("sit", "R", 0), "sitR");
        assert_eq!(tour_frame_name("sit", "R", 30), "sitFlickR");
        assert_eq!(tour_frame_name("stand", "L", 5), "standL");

        let (x, y) = tour_place(
            "below",
            "start",
            TourRect { x: 100.0, y: 100.0, w: 200.0, h: 80.0 },
            &[TourRect { x: 100.0, y: 100.0, w: 200.0, h: 80.0 }],
            1200.0,
            900.0,
            380.0,
            180.0,
            50.0,
        );
        assert_eq!((x, y), (100.0, 100.0 + 80.0 + TOUR_GAP + 50.0));
    }
}
