//! Port of icons.go: embedded fonts/icons, Lucide glyphs, state/operator icons,
//! orbit/shimmer/pulse shaders, `StateMark`, and `Glint`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use base64::Engine;
use caution::{panel, px, shader, Node, A, FX};
use sb_core::style::{MOTION_FPS, PULSE_FPS};
use sb_core::time::{clock, GoTime};
use sb_core::usage::PACE_EASE;
use sb_core::{Meta, Operator, Settings, Snapshot, State};

use crate::look::token_rgb_for;
use crate::measure::{icon, text_w};
use crate::view::{fill, LaterFn};

pub const INTER_FONT: &[u8] = include_bytes!("../assets/fonts/Inter.ttf");
pub const MONO_FONT: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono.ttf");
pub const ICON_FONT: &[u8] = include_bytes!("../assets/fonts/Lucide.ttf");
pub const APP_ICON: &[u8] = include_bytes!("../assets/icon.png");

pub fn font_uri(b: &[u8]) -> String {
    format!(
        "data:font/ttf;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(b)
    )
}

pub fn inter_uri() -> &'static str {
    static U: OnceLock<String> = OnceLock::new();
    U.get_or_init(|| font_uri(INTER_FONT))
}

pub fn mono_uri() -> &'static str {
    static U: OnceLock<String> = OnceLock::new();
    U.get_or_init(|| font_uri(MONO_FONT))
}

pub fn icon_uri() -> &'static str {
    static U: OnceLock<String> = OnceLock::new();
    U.get_or_init(|| font_uri(ICON_FONT))
}

pub const IC_LOADER: &str = "\u{e10a}";
pub const IC_HAND: &str = "\u{e1d7}";
pub const IC_CHECK: &str = "\u{e226}";
pub const IC_FAIL: &str = "\u{e084}";
pub const IC_PAUSE: &str = "\u{e07f}";
pub const IC_PLUS: &str = "\u{e13d}";
pub const IC_SEARCH: &str = "\u{e151}";
pub const IC_SPARKLES: &str = "\u{e412}";
pub const IC_TERMINAL: &str = "\u{e181}";
pub const IC_SETTINGS: &str = "\u{e154}";
pub const IC_FOLDER: &str = "\u{e0d7}";
pub const IC_BRANCH: &str = "\u{e0e2}";
pub const IC_LAYERS: &str = "\u{e529}";
pub const IC_TARGET: &str = "\u{e180}";
pub const IC_ALERT: &str = "\u{e077}";
pub const IC_SEND: &str = "\u{e152}";
pub const IC_BACK: &str = "\u{e048}";
pub const IC_BOT: &str = "\u{e1bb}";
pub const IC_ZAP: &str = "\u{e1b4}";
pub const IC_CIRCLE: &str = "\u{e076}";
pub const IC_SQUARE: &str = "\u{e167}";
pub const IC_POWER: &str = "\u{e140}";
pub const IC_RETRY: &str = "\u{e148}";
pub const IC_KEYS: &str = "\u{e284}";
pub const IC_BROOM: &str = "\u{e666}";
pub const IC_ARCHIVE: &str = "\u{e041}";
pub const IC_SLIDERS: &str = "\u{e29a}";
pub const IC_PALETTE: &str = "\u{e1dd}";
pub const IC_CLAPPER: &str = "\u{e29b}";
pub const IC_BRAIN: &str = "\u{e3c6}";
pub const IC_SERVER: &str = "\u{e153}";
pub const IC_HEADSET: &str = "\u{e5bd}";
pub const IC_FILTER: &str = "\u{e460}";
pub const IC_COPY: &str = "\u{e09e}";
pub const IC_ROCKET: &str = "\u{e286}";

/// Port of Go `stateIcon` (icons.go).
pub fn state_icon(s: State) -> &'static str {
    match s {
        State::Working | State::Starting => IC_LOADER,
        State::NeedsYou => IC_HAND,
        State::Done => IC_CHECK,
        State::Failed => IC_FAIL,
        State::Interrupted => IC_RETRY,
        State::Waiting => IC_PAUSE,
        State::Background => IC_LAYERS,
        State::Ended => IC_PAUSE,
    }
}

/// Port of Go `stateToken` (style.go).
pub fn state_token(s: State) -> &'static str {
    match s {
        State::Working | State::Starting => "stWork",
        State::NeedsYou => "stNeed",
        State::Done => "stReady",
        State::Failed => "stFail",
        State::Interrupted | State::Waiting => "stNeed",
        State::Background => "stBg",
        State::Ended => "stIdle",
    }
}

/// Port of Go `agentIcon` (icons.go).
pub fn agent_icon(provider: &str) -> &'static str {
    match provider {
        "codex" => IC_TERMINAL,
        "gemini" => IC_ZAP,
        _ => IC_SPARKLES,
    }
}

pub const OPERATOR_COLORS: [&str; 8] = [
    "$accent", "$stReady", "$stNeed", "$stFail", "$stBg", "$phRead", "$phEdit", "$inkDim",
];

pub const OPERATOR_ICONS: [(&str, &str); 16] = [
    ("rocket", IC_ROCKET),
    ("ghost", "\u{e20e}"),
    ("cat", "\u{e38c}"),
    ("bird", "\u{e3c5}"),
    ("fish", "\u{e3a6}"),
    ("rabbit", "\u{e4f6}"),
    ("turtle", "\u{e4f9}"),
    ("flame", "\u{e0d2}"),
    ("leaf", "\u{e2de}"),
    ("anchor", "\u{e03f}"),
    ("crown", "\u{e1d6}"),
    ("star", "\u{e176}"),
    ("heart", "\u{e0f2}"),
    ("moon", "\u{e11e}"),
    ("gem", "\u{e242}"),
    ("compass", "\u{e09b}"),
];

pub fn operator_icon_names() -> Vec<&'static str> {
    OPERATOR_ICONS.iter().map(|(n, _)| *n).collect()
}

pub fn operator_glyph(o: &Operator) -> &'static str {
    OPERATOR_ICONS
        .iter()
        .find(|(name, _)| *name == o.icon)
        .map(|(_, g)| *g)
        .unwrap_or(OPERATOR_ICONS[0].1)
}

/// Port of Go `operatorInk` (operators_view.go).
pub fn operator_ink(o: &Operator) -> &str {
    if o.color.is_empty() {
        OPERATOR_COLORS[0]
    } else {
        &o.color
    }
}

/// Port of Go `Settings.operator(id)` lookup helper.
pub fn find_operator<'a>(set: &'a Settings, id: &str) -> Option<&'a Operator> {
    if id.is_empty() {
        return None;
    }
    set.operators.iter().find(|o| o.id == id)
}

/// Port of Go `sessionGlyph` (icons.go).
pub fn session_glyph(set: &Settings, m: &Meta, ink: &str) -> (String, String) {
    if let Some(o) = find_operator(set, &m.operator) {
        return (operator_glyph(o).to_string(), operator_ink(o).to_string());
    }
    (agent_icon(&m.provider).to_string(), ink.to_string())
}

pub const ORBIT_FRAG: &str = "
vec2 orbitAt(float t, float k) {
  float w = 0.8975979;
  float ph = 2.0943951 * k;
  float th = 3.5903916 * t + 0.55 * sin(4.0 * w * t) + 0.4 * sin(w * t + ph) + ph;
  float v = 3.5903916 + 1.9747154 * cos(4.0 * w * t) + 0.3590392 * cos(w * t + ph);
  return vec2(th, v);
}

float stroke(vec2 q, vec2 a, vec2 b, float f) {
  vec2 e = mix(a, b, clamp(f, 0.0, 1.0)) - a;
  vec2 d = q - a;
  float h = clamp(dot(d, e) / max(dot(e, e), 1e-6), 0.0, 1.0);
  return f > 0.0 ? length(d - e * h) : 1e3;
}

float ink(float d, float hw, float em) {
  return clamp(0.5 - (d - hw) * em / 0.7, 0.0, 1.0);
}

vec4 effect(vec2 uv) {
  float em = min(u_res.x, u_res.y) - 4.0;
  float pop = sin(3.1415927 * clamp((prog - 0.62) / 0.38, 0.0, 1.0));
  vec2 p = (uv - 0.5) * u_res / (1.0 + 0.12 * pop * step(kind, 1.5));
  float s = 0.5 * min(u_res.x, u_res.y);
  // every rate below is a whole multiple of 2pi/7, so wrapping here is seamless and keeps sin() precise in long sessions
  float t = mod(u_clock + phase, 7.0);
  float w = 0.8975979;
  float d = length(p);
  float phi = atan(p.y, p.x);
  float ring = step(kind, 1.5);
  float gather = smoothstep(0.0, 0.5, prog);
  float spiral = smoothstep(0.0, 0.45, prog) * (1.0 - ring);
  float fade = 1.0 - smoothstep(0.3, 0.55, prog);
  float calm = 1.0 - smoothstep(0.0, 0.2, prog);
  float r = mix(s * (0.62 + 0.035 * sin(2.0 * w * t)), 0.418 * em, gather * ring) * pow(1.0 - spiral, 1.5);
  float g = (d - r) / 0.9;
  vec3 tint = vec3(tintR, tintG, tintB);
  vec3 kx = cross(vec3(0.57735), tint) * 0.2474;
  vec3 kd = vec3(dot(vec3(0.33333), tint)) * 0.0311 + tint * 0.9689;
  vec3 hue = smoothstep(0.05, 0.45, prog) * (vec3(toR, toG, toB) - tint);
  vec3 warm = clamp(kd + kx + hue, 0.0, 1.0);
  vec3 cool = clamp(kd - kx + hue, 0.0, 1.0);
  float a = 0.05 * exp(-g * g) * fade;
  vec3 col = tint * a;
  float laid = 0.0;
  for (int i = 0; i < 3; i++) {
    float k = float(i);
    vec2 o = orbitAt(t, k);
    float th = o.x + 5.0 * spiral * spiral;
    float lag = mod(th - phi, 6.28318);
    laid = max(laid, ring * smoothstep(0.0, 0.25, gather * 2.3 - lag));
    float tw = max(0.1 * s * exp(-lag * 0.9), 0.4);
    float e = (d - r) / tw;
    float tail = 0.8 * exp(-lag * 4.5 * (1.0 - 0.8 * gather * ring) / o.y) * exp(-e * e) * fade;
    vec2 q = p - r * vec2(cos(th), sin(th));
    float h = dot(q, q) / (s * s);
    float head = (exp(-h * 70.0) + 0.2 * exp(-h * 22.0)) * (1.0 - smoothstep(0.42, 0.55, prog));
    a += tail + head;
    col += mix(cool, warm, exp(-lag * 0.9)) * tail + warm * head;
    for (int j = 0; j < 2; j++) {
      float c = t / 0.7 + 0.5 * float(j) + 0.33333 * k;
      float age = fract(c);
      float n = mod(floor(c), 10.0);
      float rnd = fract(sin(n * 12.9898 + k * 78.233) * 43758.5453);
      float ts = t - age * 0.7;
      float sa = orbitAt(ts, k).x + (rnd - 0.5) * 0.6;
      float sr = s * (0.62 + 0.035 * sin(2.0 * w * ts) + age * (0.2 + 0.16 * rnd));
      vec2 sq = p - sr * vec2(cos(sa), sin(sa));
      float spark = 0.75 * (1.0 - age) * (1.0 - age) * exp(-dot(sq, sq) / (s * s) * 110.0) * calm;
      a += spark;
      col += warm * spark;
    }
    // comets k and k+1 are closest when this cosine is -1
    float cm = cos(w * t + 2.0943951 * k + 1.0471976);
    float mid = th + 1.0471976 + 0.3464102 * cm;
    vec2 m = p - r * vec2(cos(mid), sin(mid));
    vec2 am = abs(m) / s;
    float star = exp(-dot(am, am) * 220.0) + 0.45 * (exp(-am.x * 7.0 - am.y * am.y * 600.0) + exp(-am.y * 7.0 - am.x * am.x * 600.0));
    float glint = 0.6 * exp(-12.0 * (1.0 + cm)) * star * calm;
    a += glint;
    col += mix(warm, vec3(1.0), 0.3) * glint;
  }
  float alpha = clamp(a, 0.0, 1.0);
  col = min(col * (alpha / max(a, 0.0001)), vec3(alpha));
  if (prog <= 0.0) {
    return vec4(col, alpha);
  }
  vec2 f = vec2(p.x, -p.y) / em;
  float hw = 0.0417;
  float mark = ink(abs(length(f) - 0.418), hw, em) * max(laid, smoothstep(0.38, 0.5, prog)) * ring;
  float drawn = smoothstep(0.4, 0.82, prog);
  float lines;
  if (kind < 0.5) {
    vec2 l = vec2(-0.169, -0.001), v = vec2(-0.064, -0.106), rt = vec2(0.166, 0.124);
    float cut = 0.31;
    lines = min(stroke(f, l, v, drawn / cut), stroke(f, v, rt, (drawn - cut) / (1.0 - cut)));
  } else if (kind < 1.5) {
    float x = 0.1243;
    lines = min(stroke(f, vec2(-x, x), vec2(x, -x), drawn * 2.0), stroke(f, vec2(x, x), vec2(-x, -x), drawn * 2.0 - 1.0));
  } else {
    float b = clamp((prog - 0.42) / 0.58, 0.0, 1.0);
    float wave = abs(length(f) - 0.5 * sqrt(b)) / (0.02 + 0.08 * b);
    float core = dot(f, f) / (0.0004 + 0.03 * b);
    mark = (exp(-wave * wave) * 0.8 + exp(-core)) * (1.0 - b) * (1.0 - b) * step(0.001, b);
    lines = 1e3;
  }
  mark = max(mark, ink(lines, hw, em));
  vec3 to = vec3(toR, toG, toB);
  return vec4(to * mark + col * (1.0 - mark), mark + alpha * (1.0 - mark));
}";

pub const STILL_FRAG: &str = "vec4 effect(vec2 uv) { return src(uv); }";

pub const LAND_FOR: Duration = Duration::from_millis(560);
pub const LAND_STEP: Duration = Duration::from_millis(16);
pub const NO_INK: &str = "#00000000";
pub const GOLDEN_TURN: f64 = 0.6180339887;

pub fn land_kind(glyph: &str) -> Option<f64> {
    match glyph {
        IC_CHECK => Some(0.0),
        IC_FAIL => Some(1.0),
        IC_HAND => Some(2.0),
        _ => None,
    }
}

static MARK_COUNT: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
pub struct StateMark {
    pub box_: Node,
    inner: Rc<RefCell<StateMarkInner>>,
}

struct StateMarkInner {
    box_: Node,
    glyph: Node,
    orbit: Option<Node>,
    after: Option<LaterFn>,
    size: f64,
    shown: String,
    color: String,
    tint: [f64; 3],
    landed: Option<GoTime>,
    gen: i64,
    phase: f64,
    rate: f64,
}

impl StateMark {
    /// Port of Go `newMark` (icons.go).
    pub fn new(set: &Settings, after: Option<LaterFn>, glyph: &str, size: f64, color: &str) -> Self {
        let glyph_node = icon("", size, color).anchor(A {
            center_x: px(0.0),
            center_y: px(0.0),
            ..A::default()
        });
        let box_ = panel()
            .w(size + 4.0)
            .h(size + 4.0)
            .kids([glyph_node.clone()]);
        let n = MARK_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
        let phase = ((n as f64 * GOLDEN_TURN) % 1.0) * 7.0;
        let inner = Rc::new(RefCell::new(StateMarkInner {
            box_: box_.clone(),
            glyph: glyph_node,
            orbit: None,
            after,
            size,
            shown: String::new(),
            color: String::new(),
            tint: [0.0; 3],
            landed: None,
            gen: 0,
            phase,
            rate: 1.0,
        }));
        let m = StateMark { box_, inner };
        m.set(set, glyph, color);
        m
    }

    pub fn landing(&self) -> bool {
        self.inner.borrow().landed.is_some()
    }

    pub fn set(&self, set: &Settings, glyph: &str, color: &str) {
        let mut st = self.inner.borrow_mut();
        let from = st.shown.clone();
        st.shown = glyph.to_string();
        let lands = land_kind(glyph).is_some();
        if glyph == IC_LOADER {
            st.spin(set, color);
        } else if st.landed.is_some() && glyph == from && color == st.color {
            // keep landing animation running
        } else if lands
            && from == IC_LOADER
            && st.orbit.is_some()
            && st.after.is_some()
            && !sb_platform::reduce_motion()
        {
            drop(st);
            self.land(set, glyph, color);
        } else {
            st.still(glyph, color);
        }
    }

    fn land(&self, set: &Settings, glyph: &str, color: &str) {
        let (gen, after) = {
            let mut st = self.inner.borrow_mut();
            st.color = color.to_string();
            st.landed = Some(clock::now());
            st.gen += 1;
            let to = mark_tint(set, color);
            let kind = land_kind(glyph).unwrap_or(0.0);
            let u = st.uniforms(st.tint, to, kind, 0.0);
            if let Some(orbit) = &st.orbit {
                orbit.set_uniforms(u);
            }
            (st.gen, st.after.clone())
        };
        if let Some(after) = after {
            let me = self.clone();
            after(LAND_STEP, Box::new(move || me.step(gen)));
        }
    }

    fn step(&self, gen: i64) {
        let next_after = {
            let mut st = self.inner.borrow_mut();
            if gen != st.gen {
                return;
            }
            let Some(landed) = st.landed else { return };
            let elapsed = (clock::now().0 - landed.0).num_nanoseconds().unwrap_or(0) as f64;
            let p = elapsed / LAND_FOR.as_nanos() as f64;
            if p >= 1.0 {
                let shown = st.shown.clone();
                let color = st.color.clone();
                st.still(&shown, &color);
                return;
            }
            if let Some(orbit) = &st.orbit {
                orbit.set_uniforms([("prog", p)]);
            }
            let b = (p - 0.42) / 0.58;
            if land_kind(&st.shown) == Some(2.0) && b > 0.0 {
                let sz = st.size * (0.5 + 0.5 * overshoot(b));
                st.glyph
                    .set_text(&st.shown)
                    .set_color(&st.color)
                    .font_size(sz);
            }
            st.after.clone()
        };
        if let Some(after) = next_after {
            let me = self.clone();
            after(LAND_STEP, Box::new(move || me.step(gen)));
        }
    }

    pub fn retint(&self, set: &Settings) {
        let mut st = self.inner.borrow_mut();
        st.retint(set);
    }

    pub fn pace(&self, rate: f64) {
        let mut st = self.inner.borrow_mut();
        if rate == st.rate {
            return;
        }
        st.rate = rate;
        if let Some(orbit) = &st.orbit {
            orbit.set_uniform("u_rate", rate);
        }
    }

    pub fn glyph_node(&self) -> Node {
        self.inner.borrow().glyph.clone()
    }
}

impl StateMarkInner {
    fn spin(&mut self, set: &Settings, color: &str) {
        self.color = color.to_string();
        self.glyph
            .set_text(IC_LOADER)
            .set_color(NO_INK)
            .font_size(self.size);
        if self.orbit.is_none() {
            self.tint = mark_tint(set, color);
            let u = self.uniforms(self.tint, self.tint, 0.0, 0.0);
            let orb = shader(FX::new(ORBIT_FRAG).animate(true).uniforms(u)).anchor(fill());
            self.box_.add(orb.clone());
            self.orbit = Some(orb);
            return;
        }
        if self.landed.is_some() {
            self.stop();
            self.tint = mark_tint(set, color);
            let u = self.uniforms(self.tint, self.tint, 0.0, 0.0);
            if let Some(orb) = &self.orbit {
                orb.set_uniforms(u);
            }
            return;
        }
        self.retint(set);
    }

    fn stop(&mut self) {
        self.landed = None;
        self.gen += 1;
    }

    fn still(&mut self, glyph: &str, color: &str) {
        self.stop();
        self.color = color.to_string();
        if let Some(orb) = self.orbit.take() {
            orb.remove();
        }
        self.glyph
            .set_text(glyph)
            .set_color(color)
            .font_size(self.size);
    }

    fn retint(&mut self, set: &Settings) {
        if self.landed.is_some() {
            let shown = self.shown.clone();
            let color = self.color.clone();
            self.still(&shown, &color);
            return;
        }
        if self.orbit.is_none() {
            return;
        }
        let tint = mark_tint(set, &self.color);
        if tint != self.tint {
            self.tint = tint;
            let u = self.uniforms(tint, tint, 0.0, 0.0);
            if let Some(orb) = &self.orbit {
                orb.set_uniforms(u);
            }
        }
    }

    fn uniforms(&self, from: [f64; 3], to: [f64; 3], kind: f64, prog: f64) -> BTreeMap<String, f64> {
        let mut u = orbit_uniforms(from, to, kind, prog);
        u.insert("phase".into(), self.phase);
        u.insert("u_rate".into(), self.rate);
        u.insert("u_rateEase".into(), PACE_EASE);
        u.insert("u_fps".into(), MOTION_FPS as f64);
        u
    }
}

pub fn overshoot(x: f64) -> f64 {
    let x = x - 1.0;
    1.0 + x * x * (2.7 * x + 1.7)
}

pub fn mark_tint(set: &Settings, color: &str) -> [f64; 3] {
    token_rgb_for(set, color.trim_start_matches('$'))
}

pub fn orbit_uniforms(from: [f64; 3], to: [f64; 3], kind: f64, prog: f64) -> BTreeMap<String, f64> {
    BTreeMap::from([
        ("tintR".into(), from[0]),
        ("tintG".into(), from[1]),
        ("tintB".into(), from[2]),
        ("toR".into(), to[0]),
        ("toG".into(), to[1]),
        ("toB".into(), to[2]),
        ("kind".into(), kind),
        ("prog".into(), prog),
    ])
}

pub const SHIMMER_FRAG: &str = "
vec4 effect(vec2 uv) {
  vec4 c = src(uv);
  float x = mix(-60.0, u_w + 60.0, fract(u_time / 3.2));
  float d = (uv.x * u_res.x - x) / 28.0;
  float band = exp(-d * d);
  c.rgb = mix(c.rgb, vec3(u_r, u_g, u_b) * c.a, band * 0.55);
  return c;
}";

pub const PULSE_FRAG: &str = "
vec4 effect(vec2 uv) {
  vec2 p = uv * u_res;
  vec2 q = abs(p - 0.5 * u_res) - (0.5 * u_res - rad);
  float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - rad;
  float m = clamp(0.5 - d, 0.0, 1.0);
  float a = amp * (0.5 - 0.5 * cos(u_time * 1.5708));
  float n = fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715))));
  vec3 c = mix(vec3(baseR, baseG, baseB), vec3(tintR, tintG, tintB), a) + (n - 0.5) * 0.996 / 255.0;
  return vec4(c * m, m);
}";

pub const PULSE_FPS_F64: f64 = PULSE_FPS as f64;

/// Port of Go `glint` (icons.go): shimmer shader controller on a text node.
#[derive(Clone)]
pub struct Glint {
    pub n: Node,
    pub on: bool,
    pub w: f64,
    pub tint: [f64; 3],
}

impl Glint {
    pub fn new(n: Node) -> Self {
        Self {
            n,
            on: false,
            w: 0.0,
            tint: [0.0; 3],
        }
    }

    pub fn set(&mut self, set: &Settings, text: &str, size: f64, mono: bool, on: bool) {
        if on {
            let w = text_w(text, size, mono);
            let tint = token_rgb_for(set, "accent");
            if !self.on || w != self.w || tint != self.tint {
                self.w = w;
                self.tint = tint;
                self.n.effect(FX::new(SHIMMER_FRAG).animate(true).uniforms([
                    ("u_w", w),
                    ("u_r", tint[0]),
                    ("u_g", tint[1]),
                    ("u_b", tint[2]),
                    ("u_fps", MOTION_FPS as f64),
                ]));
            }
        } else if self.on {
            self.n.effect(FX::new(STILL_FRAG));
        }
        self.on = on;
    }

    pub fn retint(&mut self, set: &Settings) {
        if self.on {
            let tint = token_rgb_for(set, "accent");
            if tint != self.tint {
                self.tint = tint;
                self.n.effect(FX::new(SHIMMER_FRAG).animate(true).uniforms([
                    ("u_w", self.w),
                    ("u_r", tint[0]),
                    ("u_g", tint[1]),
                    ("u_b", tint[2]),
                    ("u_fps", MOTION_FPS as f64),
                ]));
            }
        }
    }
}

/// Port of Go `thinking` (icons.go).
pub fn thinking(s: &Snapshot) -> bool {
    s.state == State::Working && s.activity == "Thinking"
}
