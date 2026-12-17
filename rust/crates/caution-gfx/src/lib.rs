//! Geometry and retained painting, ported from caution v1.9.3.
//! Text, font identifiers and shader sources use Arc<str>; uniforms use
//! `Vec<(Arc<str>, f32)>` (zero heap allocations when empty) instead of a Go map.
//! Clock references use Arc<Mutex<Clock>> for shared identity. reset() retains
//! frame buffer capacity.
use std::sync::{Arc, LazyLock, Mutex};
static EMPTY_TEXT: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from(""));
#[inline]
fn empty_text() -> Arc<str> {
    EMPTY_TEXT.clone()
}
#[inline]
pub(crate) fn arc_str_eq(a: &Arc<str>, b: &Arc<str>) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    let len = a.len();
    if len != b.len() {
        return false;
    }
    if std::ptr::eq(a.as_ptr(), b.as_ptr()) {
        return true;
    }
    bytes_eq_same_len(a, b, len)
}
#[inline]
fn bytes_eq_same_len(a: &[u8], b: &[u8], len: usize) -> bool {
    if len <= 16 {
        if len >= 8 {
            let a0 = u64::from_ne_bytes(a[..8].try_into().unwrap());
            let b0 = u64::from_ne_bytes(b[..8].try_into().unwrap());
            let a1 = u64::from_ne_bytes(a[len - 8..].try_into().unwrap());
            let b1 = u64::from_ne_bytes(b[len - 8..].try_into().unwrap());
            return (a0 == b0) & (a1 == b1);
        }
        if len >= 4 {
            let a0 = u32::from_ne_bytes(a[..4].try_into().unwrap());
            let b0 = u32::from_ne_bytes(b[..4].try_into().unwrap());
            let a1 = u32::from_ne_bytes(a[len - 4..].try_into().unwrap());
            let b1 = u32::from_ne_bytes(b[len - 4..].try_into().unwrap());
            return (a0 == b0) & (a1 == b1);
        }
        return match len {
            0 => true,
            1 => a[0] == b[0],
            2 => (a[0] == b[0]) & (a[1] == b[1]),
            _ => (a[0] == b[0]) & (a[1] == b[1]) & (a[2] == b[2]),
        };
    }
    if len <= 32 {
        let a0 = u128::from_ne_bytes(a[..16].try_into().unwrap());
        let b0 = u128::from_ne_bytes(b[..16].try_into().unwrap());
        let a1 = u128::from_ne_bytes(a[len - 16..].try_into().unwrap());
        let b1 = u128::from_ne_bytes(b[len - 16..].try_into().unwrap());
        return (a0 == b0) & (a1 == b1);
    }
    a == b
}
pub mod damage;
pub mod encode;
pub use damage::*;
pub use encode::*;
pub type Uniforms = Vec<(Arc<str>, f32)>;
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
impl PartialEq for Rect {
    #[inline]
    fn eq(&self, o: &Self) -> bool {
        (self.x == o.x) & (self.y == o.y) & (self.w == o.w) & (self.h == o.h)
    }
}
pub const fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}
#[inline]
pub fn intersect(a: Rect, b: Rect) -> Rect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    r(
        x,
        y,
        0f32.max((a.x + a.w).min(b.x + b.w) - x),
        0f32.max((a.y + a.h).min(b.y + b.h) - y),
    )
}
#[inline]
pub fn inset(a: Rect, d: f32) -> Rect {
    r(a.x + d, a.y + d, a.w - 2. * d, a.h - 2. * d)
}
#[inline]
pub fn inflate(a: Rect, d: f32) -> Rect {
    inset(a, -d)
}
#[inline]
pub fn overlaps(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}
#[inline]
pub fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    r(
        x,
        y,
        (a.x + a.w).max(b.x + b.w) - x,
        (a.y + a.h).max(b.y + b.h) - y,
    )
}
pub const NO_CLIP: Rect = r(-1e6, -1e6, 2e6, 2e6);
impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        r(x, y, w, h)
    }
    #[inline]
    pub fn intersect(self, b: Self) -> Self {
        intersect(self, b)
    }
    #[inline]
    pub fn inset(self, d: f32) -> Self {
        inset(self, d)
    }
    #[inline]
    pub fn inflate(self, d: f32) -> Self {
        inflate(self, d)
    }
    #[inline]
    pub fn overlaps(self, b: Self) -> bool {
        overlaps(self, b)
    }
    #[inline]
    pub fn union(self, b: Self) -> Self {
        union(self, b)
    }
}
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub struct Corners {
    pub tl: f32,
    pub tr: f32,
    pub br: f32,
    pub bl: f32,
}
impl PartialEq for Corners {
    #[inline]
    fn eq(&self, o: &Self) -> bool {
        (self.tl == o.tl) & (self.tr == o.tr) & (self.br == o.br) & (self.bl == o.bl)
    }
}
pub const fn corner_radius(v: f32) -> Corners {
    Corners {
        tl: v,
        tr: v,
        br: v,
        bl: v,
    }
}
impl Corners {
    pub const fn all(v: f32) -> Self {
        corner_radius(v)
    }
}
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}
impl PartialEq for Color {
    #[inline]
    fn eq(&self, o: &Self) -> bool {
        (self.r == o.r) & (self.g == o.g) & (self.b == o.b) & (self.a == o.a)
    }
}
pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Color {
    Color { r, g, b, a }
}
pub const WHITE: Color = rgba(1., 1., 1., 1.);
pub const BLACK: Color = rgba(0., 0., 0., 1.);
pub const TRANSPARENT: Color = rgba(0., 0., 0., 0.);
pub fn valid_hex(s: &str) -> bool {
    let s = s.strip_prefix('#').unwrap_or(s);
    matches!(s.len(), 3 | 6 | 8) && s.bytes().all(|v| v.is_ascii_hexdigit())
}
pub fn hex(s: &str) -> Color {
    let s = s.strip_prefix('#').unwrap_or(s);
    let expanded;
    let s = if s.len() == 3 {
        let b = s.as_bytes();
        expanded = [b[0], b[0], b[1], b[1], b[2], b[2]];
        std::str::from_utf8(&expanded).unwrap_or("")
    } else {
        s
    };
    let Some(head) = s.get(..6) else {
        return TRANSPARENT;
    };
    let Ok(n) = u32::from_str_radix(head, 16) else {
        return TRANSPARENT;
    };
    let a = if s.len() == 8 {
        u8::from_str_radix(&s[6..], 16)
            .map(|v| v as f32 / 255.)
            .unwrap_or(1.)
    } else {
        1.
    };
    rgba(
        ((n >> 16) & 255) as f32 / 255.,
        ((n >> 8) & 255) as f32 / 255.,
        (n & 255) as f32 / 255.,
        a,
    )
}
#[inline]
pub fn with_alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}
#[inline]
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    rgba(
        a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t,
        a.b + (b.b - a.b) * t,
        a.a + (b.a - a.a) * t,
    )
}
impl Color {
    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        rgba(r, g, b, a)
    }
    pub fn hex(s: &str) -> Self {
        hex(s)
    }
    #[inline]
    pub fn with_alpha(self, a: f32) -> Self {
        with_alpha(self, a)
    }
    #[inline]
    pub fn mix(self, b: Self, t: f32) -> Self {
        mix(self, b, t)
    }
}
#[derive(Debug)]
pub struct Font {
    pub size: f32,
    pub weight: i32,
    pub italic: bool,
    pub mono: bool,
    pub family: Arc<str>,
    pub key: Arc<str>,
}
impl Clone for Font {
    #[inline]
    fn clone(&self) -> Self {
        Self {
            size: self.size,
            weight: self.weight,
            italic: self.italic,
            mono: self.mono,
            family: self.family.clone(),
            key: self.key.clone(),
        }
    }
}
impl PartialEq for Font {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        (self.size == other.size)
            & (self.weight == other.weight)
            & (self.italic == other.italic)
            & (self.mono == other.mono)
            && arc_str_eq(&self.key, &other.key)
            && arc_str_eq(&self.family, &other.family)
    }
}
impl Default for Font {
    #[inline]
    fn default() -> Self {
        let empty = &*EMPTY_TEXT;
        Self {
            size: 0.,
            weight: 0,
            italic: false,
            mono: false,
            family: empty.clone(),
            key: empty.clone(),
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct FontOpts {
    pub weight: i32,
    pub italic: bool,
    pub mono: bool,
    pub family: Arc<str>,
}
impl Default for FontOpts {
    #[inline]
    fn default() -> Self {
        Self {
            weight: 0,
            italic: false,
            mono: false,
            family: empty_text(),
        }
    }
}
// fmt %g uses exponent notation below 1e-4 and from 1e6, with signed,
// two-digit exponents; Rust Display otherwise selects different notation.
fn go_font_size(size: f32) -> String {
    if size.is_nan() {
        return "NaN".into();
    }
    if size.is_infinite() {
        return if size.is_sign_positive() {
            "+Inf".into()
        } else {
            "-Inf".into()
        };
    }
    let sci = format!("{size:e}");
    let (mantissa, exp) = sci.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    if exp < -4 || exp >= 6 {
        format!("{mantissa}e{exp:+03}")
    } else {
        size.to_string()
    }
}
struct CachedFontKey {
    size_bits: u32,
    weight: i32,
    flags: u8,
    family: Arc<str>,
    key: Arc<str>,
}
struct FontKeyCache {
    entries: [Option<CachedFontKey>; 16],
    next: usize,
}
thread_local! {
    static FONT_KEY_CACHE: std::cell::RefCell<FontKeyCache> = const {
        std::cell::RefCell::new(FontKeyCache {
            entries: [const { None }; 16],
            next: 0,
        })
    };
}
pub fn new_font(size: f32, opts: FontOpts) -> Font {
    let weight = if opts.weight == 0 { 400 } else { opts.weight };
    let size_bits = size.to_bits();
    let flags = u8::from(opts.italic) | (u8::from(opts.mono) << 1);
    let key = FONT_KEY_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        for slot in cache.entries.iter().flatten() {
            if slot.size_bits == size_bits
                && slot.weight == weight
                && slot.flags == flags
                && arc_str_eq(&slot.family, &opts.family)
            {
                return slot.key.clone();
            }
        }
        let key: Arc<str> = format!(
            "{}{}{}:{}|{}",
            weight,
            if opts.italic { "i" } else { "" },
            if opts.mono { "m" } else { "" },
            go_font_size(size),
            opts.family
        )
        .into();
        let idx = cache.next;
        cache.next = (idx + 1) & 15;
        cache.entries[idx] = Some(CachedFontKey {
            size_bits,
            weight,
            flags,
            family: opts.family.clone(),
            key: key.clone(),
        });
        key
    });
    Font {
        size,
        weight,
        italic: opts.italic,
        mono: opts.mono,
        family: opts.family,
        key,
    }
}
impl Font {
    pub fn new(size: f32, opts: FontOpts) -> Self {
        new_font(size, opts)
    }
}
#[derive(Clone, Debug, Default)]
pub struct Clock {
    at: f64,
    rate: f64,
    value: f64,
    running: bool,
}
impl Clock {
    pub fn advance(&mut self, now: f32, target: f32, ease: f32) -> f32 {
        let t = now as f64;
        if !self.running {
            self.at = t;
            self.rate = target as f64;
            self.running = true;
            return self.value as f32;
        }
        let dt = (t - self.at).min(0.1);
        self.at = t;
        if dt <= 0. {
            return self.value as f32;
        }
        let from = self.rate;
        let k = if ease > 0. {
            1. - (-dt / ease as f64).exp()
        } else {
            1.
        };
        self.rate += (target as f64 - from) * k;
        self.value += dt * (from + self.rate) / 2.;
        self.value as f32
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum CmdKind {
    #[default]
    Rect,
    Shadow,
    Text,
    LayerBegin,
    LayerEnd,
    ShaderQuad,
    Image,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fit {
    #[default]
    Empty,
    Fill,
    Contain,
    Cover,
}
#[derive(Debug)]
#[repr(C)]
pub struct Cmd {
    pub rect: Rect,
    pub clip: Rect,
    pub color: Color,
    pub radii: Corners,
    pub border: Color,
    pub clip_r: f32,
    pub border_width: f32,
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub fps: f32,
    pub kind: CmdKind,
    pub crisp: bool,
    pub animated: bool,
    pub fit: Fit,
    pub text: Arc<str>,
    pub font: Font,
    pub src: Arc<str>,
    pub frag: Arc<str>,
    pub uniforms: Uniforms,
    pub uv: [f32; 4],
    pub clock: Option<Arc<Mutex<Clock>>>,
}
impl Clone for Cmd {
    #[inline]
    fn clone(&self) -> Self {
        Self {
            rect: self.rect,
            clip: self.clip,
            color: self.color,
            radii: self.radii,
            border: self.border,
            clip_r: self.clip_r,
            border_width: self.border_width,
            x: self.x,
            y: self.y,
            blur: self.blur,
            fps: self.fps,
            kind: self.kind,
            crisp: self.crisp,
            animated: self.animated,
            fit: self.fit,
            text: self.text.clone(),
            font: self.font.clone(),
            src: self.src.clone(),
            frag: self.frag.clone(),
            uniforms: if self.uniforms.is_empty() {
                Uniforms::new()
            } else {
                self.uniforms.clone()
            },
            uv: self.uv,
            clock: self.clock.clone(),
        }
    }
}
impl Default for Cmd {
    #[inline]
    fn default() -> Self {
        let empty = &*EMPTY_TEXT;
        Self {
            kind: CmdKind::Rect,
            rect: Rect::default(),
            radii: Corners::default(),
            clip: Rect::default(),
            clip_r: 0.,
            animated: false,
            fps: 0.,
            color: Color::default(),
            border: Color::default(),
            border_width: 0.,
            blur: 0.,
            crisp: false,
            x: 0.,
            y: 0.,
            text: empty.clone(),
            font: Font {
                size: 0.,
                weight: 0,
                italic: false,
                mono: false,
                family: empty.clone(),
                key: empty.clone(),
            },
            src: empty.clone(),
            fit: Fit::default(),
            frag: empty.clone(),
            uniforms: Uniforms::new(),
            uv: [0.; 4],
            clock: None,
        }
    }
}
impl Fit {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "",
            Self::Fill => "fill",
            Self::Contain => "contain",
            Self::Cover => "cover",
        }
    }
}
pub type Measure = dyn Fn(&Font, &str) -> (f32, f32, f32) + Send + Sync;
pub struct DisplayList {
    pub cmds: Vec<Cmd>,
    pub geom_animation: bool,
    pub measure: Option<Arc<Measure>>,
    clips: Vec<(Rect, f32)>,
    layers: Vec<Rect>,
    empty: Arc<str>,
}
impl Default for DisplayList {
    #[inline]
    fn default() -> Self {
        Self {
            cmds: Vec::new(),
            geom_animation: false,
            measure: None,
            clips: Vec::new(),
            layers: Vec::new(),
            empty: empty_text(),
        }
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct RectOpts {
    pub radius: Corners,
    pub border_width: f32,
    pub border_color: Option<Color>,
}
fn within(a: Rect, b: Rect) -> bool {
    a.x >= b.x - 0.01
        && a.y >= b.y - 0.01
        && a.x + a.w <= b.x + b.w + 0.01
        && a.y + a.h <= b.y + b.h + 0.01
}
impl DisplayList {
    pub fn new() -> Self {
        Self::default()
    }
    #[inline]
    pub fn reset(&mut self) {
        self.cmds.clear();
        self.clips.clear();
        self.layers.clear();
        self.geom_animation = false;
    }
    #[inline]
    fn clip_pair(&self) -> (Rect, f32) {
        self.clips.last().copied().unwrap_or((NO_CLIP, 0.))
    }
    #[inline]
    pub fn clip(&self) -> Rect {
        self.clips.last().map(|c| c.0).unwrap_or(NO_CLIP)
    }
    #[inline]
    pub fn clip_radius(&self) -> f32 {
        self.clips.last().map(|c| c.1).unwrap_or(0.)
    }
    #[inline]
    pub fn wants_animation(&self) -> bool {
        self.geom_animation || self.cmds.iter().any(|c| c.animated)
    }
    #[inline]
    pub fn rect(&mut self, r: Rect, color: Color, opts: RectOpts) {
        let empty = &self.empty;
        let (clip, clip_r) = self.clip_pair();
        self.cmds.push(Cmd {
            kind: CmdKind::Rect,
            rect: r,
            radii: opts.radius,
            clip,
            clip_r,
            animated: false,
            fps: 0.,
            color,
            border: opts.border_color.unwrap_or(color),
            border_width: opts.border_width,
            blur: 0.,
            crisp: false,
            x: 0.,
            y: 0.,
            text: empty.clone(),
            font: Font {
                size: 0.,
                weight: 0,
                italic: false,
                mono: false,
                family: empty.clone(),
                key: empty.clone(),
            },
            src: empty.clone(),
            fit: Fit::Empty,
            frag: empty.clone(),
            uniforms: Uniforms::new(),
            uv: [0.; 4],
            clock: None,
        });
    }
    #[inline]
    pub fn fill(&mut self, r: Rect, color: Color, radius: Corners) {
        self.rect(
            r,
            color,
            RectOpts {
                radius,
                ..RectOpts::default()
            },
        );
    }
    #[inline]
    pub fn fill_crisp(&mut self, r: Rect, color: Color) {
        let empty = &self.empty;
        let (clip, clip_r) = self.clip_pair();
        self.cmds.push(Cmd {
            kind: CmdKind::Rect,
            rect: r,
            radii: Corners::default(),
            clip,
            clip_r,
            animated: false,
            fps: 0.,
            color,
            border: color,
            border_width: 0.,
            blur: 0.,
            crisp: true,
            x: 0.,
            y: 0.,
            text: empty.clone(),
            font: Font {
                size: 0.,
                weight: 0,
                italic: false,
                mono: false,
                family: empty.clone(),
                key: empty.clone(),
            },
            src: empty.clone(),
            fit: Fit::Empty,
            frag: empty.clone(),
            uniforms: Uniforms::new(),
            uv: [0.; 4],
            clock: None,
        });
    }
    #[inline]
    pub fn shadow(&mut self, r: Rect, color: Color, blur: f32, radius: Corners, dx: f32, dy: f32) {
        let empty = &self.empty;
        let (clip, clip_r) = self.clip_pair();
        self.cmds.push(Cmd {
            kind: CmdKind::Shadow,
            rect: Rect {
                x: r.x + dx,
                y: r.y + dy,
                ..r
            },
            radii: radius,
            clip,
            clip_r,
            animated: false,
            fps: 0.,
            color,
            border: Color::default(),
            border_width: 0.,
            blur,
            crisp: false,
            x: 0.,
            y: 0.,
            text: empty.clone(),
            font: Font {
                size: 0.,
                weight: 0,
                italic: false,
                mono: false,
                family: empty.clone(),
                key: empty.clone(),
            },
            src: empty.clone(),
            fit: Fit::Empty,
            frag: empty.clone(),
            uniforms: Uniforms::new(),
            uv: [0.; 4],
            clock: None,
        });
    }
    #[inline]
    pub fn text(&mut self, s: impl Into<Arc<str>>, x: f32, y: f32, font: Font, color: Color) {
        let text = s.into();
        let rect = self
            .measure
            .as_ref()
            .map(|f| {
                let (w, a, d) = f(&font, &text);
                r(x, y, w, a + d)
            })
            .unwrap_or_default();
        let empty = &self.empty;
        let (clip, clip_r) = self.clip_pair();
        self.cmds.push(Cmd {
            kind: CmdKind::Text,
            rect,
            radii: Corners::default(),
            clip,
            clip_r,
            animated: false,
            fps: 0.,
            color,
            border: Color::default(),
            border_width: 0.,
            blur: 0.,
            crisp: false,
            x,
            y,
            text,
            font,
            src: empty.clone(),
            fit: Fit::Empty,
            frag: empty.clone(),
            uniforms: Uniforms::new(),
            uv: [0.; 4],
            clock: None,
        });
    }
    pub fn image(&mut self, r: Rect, src: impl Into<Arc<str>>, fit: Fit, radii: Corners) {
        let empty = &self.empty;
        let (clip, clip_r) = self.clip_pair();
        self.cmds.push(Cmd {
            kind: CmdKind::Image,
            rect: r,
            radii,
            clip,
            clip_r,
            animated: false,
            fps: 0.,
            color: Color::default(),
            border: Color::default(),
            border_width: 0.,
            blur: 0.,
            crisp: false,
            x: 0.,
            y: 0.,
            text: empty.clone(),
            font: Font {
                size: 0.,
                weight: 0,
                italic: false,
                mono: false,
                family: empty.clone(),
                key: empty.clone(),
            },
            src: src.into(),
            fit,
            frag: empty.clone(),
            uniforms: Uniforms::new(),
            uv: [0.; 4],
            clock: None,
        });
    }
    #[inline]
    pub fn push_clip(&mut self, r: Rect) {
        self.push_round_clip(r, 0.);
    }
    #[inline]
    pub fn push_round_clip(&mut self, r: Rect, mut rad: f32) {
        let (outer, outer_r) = self.clip_pair();
        let inside = within(r, outer);
        let covers = within(outer, r);
        if inside && covers {
            rad = rad.max(outer_r)
        } else if covers {
            rad = outer_r
        } else if !inside {
            rad = 0.
        }
        self.clips.push((intersect(outer, r), rad));
    }
    #[inline]
    pub fn pop_clip(&mut self) {
        self.clips.pop();
    }
    pub fn begin_layer(&mut self, a: Rect) {
        let x = a.x.floor();
        let y = a.y.floor();
        let rect = r(x, y, (a.x + a.w).ceil() - x, (a.y + a.h).ceil() - y);
        self.layers.push(rect);
        let empty = &self.empty;
        self.cmds.push(Cmd {
            kind: CmdKind::LayerBegin,
            rect,
            radii: Corners::default(),
            clip: Rect::default(),
            clip_r: 0.,
            animated: false,
            fps: 0.,
            color: Color::default(),
            border: Color::default(),
            border_width: 0.,
            blur: 0.,
            crisp: false,
            x: 0.,
            y: 0.,
            text: empty.clone(),
            font: Font {
                size: 0.,
                weight: 0,
                italic: false,
                mono: false,
                family: empty.clone(),
                key: empty.clone(),
            },
            src: empty.clone(),
            fit: Fit::Empty,
            frag: empty.clone(),
            uniforms: Uniforms::new(),
            uv: [0.; 4],
            clock: None,
        });
    }
    pub fn end_layer(&mut self, frag: impl Into<Arc<str>>, uniforms: Uniforms, animate: bool) {
        self.end_layer_at(frag, uniforms, animate, 0.);
    }
    pub fn end_layer_at(
        &mut self,
        frag: impl Into<Arc<str>>,
        uniforms: Uniforms,
        animate: bool,
        fps: f32,
    ) {
        if let Some(rect) = self.layers.pop() {
            let empty = &self.empty;
            self.cmds.push(Cmd {
                kind: CmdKind::LayerEnd,
                rect,
                radii: Corners::default(),
                clip: Rect::default(),
                clip_r: 0.,
                animated: animate,
                fps,
                color: Color::default(),
                border: Color::default(),
                border_width: 0.,
                blur: 0.,
                crisp: false,
                x: 0.,
                y: 0.,
                text: empty.clone(),
                font: Font {
                    size: 0.,
                    weight: 0,
                    italic: false,
                    mono: false,
                    family: empty.clone(),
                    key: empty.clone(),
                },
                src: empty.clone(),
                fit: Fit::Empty,
                frag: frag.into(),
                uniforms,
                uv: [0.; 4],
                clock: None,
            });
        }
    }
    pub fn shader_quad(
        &mut self,
        r: Rect,
        frag: impl Into<Arc<str>>,
        uniforms: Uniforms,
        animate: bool,
    ) {
        self.clocked_shader_quad(r, frag, uniforms, animate, 0., None);
    }
    pub fn clocked_shader_quad(
        &mut self,
        r: Rect,
        frag: impl Into<Arc<str>>,
        uniforms: Uniforms,
        animate: bool,
        fps: f32,
        clock: Option<Arc<Mutex<Clock>>>,
    ) {
        let c = intersect(self.clip(), r);
        if c.w <= 0. || c.h <= 0. || r.w <= 0. || r.h <= 0. {
            return;
        }
        let empty = &self.empty;
        self.cmds.push(Cmd {
            kind: CmdKind::ShaderQuad,
            rect: c,
            radii: Corners::default(),
            clip: Rect::default(),
            clip_r: 0.,
            animated: animate,
            fps,
            color: Color::default(),
            border: Color::default(),
            border_width: 0.,
            blur: 0.,
            crisp: false,
            x: 0.,
            y: 0.,
            text: empty.clone(),
            font: Font {
                size: 0.,
                weight: 0,
                italic: false,
                mono: false,
                family: empty.clone(),
                key: empty.clone(),
            },
            src: empty.clone(),
            fit: Fit::Empty,
            frag: frag.into(),
            uniforms,
            uv: [
                (c.x - r.x) / r.w,
                (c.y - r.y) / r.h,
                (c.x + c.w - r.x) / r.w,
                (c.y + c.h - r.y) / r.h,
            ],
            clock,
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clock_easing() {
        let mut c = Clock::default();
        let frame = 1f32 / 60.;
        let mut now = 10.;
        let mut prev = c.advance(now, 30., 1.);
        for _ in 0..120 {
            now += frame;
            prev = c.advance(now, 30., 1.);
        }
        let mut speeds = Vec::new();
        for _ in 0..240 {
            now += frame;
            let v = c.advance(now, 120., 1.);
            let step = v - prev;
            assert!(step <= 120. * frame + 1e-3);
            speeds.push(step / frame);
            prev = v;
        }
        assert!(speeds[0] <= 33.);
        for s in speeds.windows(2) {
            assert!(s[1] >= s[0] - 0.5);
        }
        assert!((speeds.last().unwrap() - 120.).abs() < 3.);
    }
    #[test]
    fn clock_gap() {
        let mut c = Clock::default();
        c.advance(1., 50., 0.);
        let before = c.advance(1.5, 50., 0.);
        assert!(c.advance(60., 50., 0.) - before <= 5. + 1e-3);
    }
    #[test]
    fn reset_keeps_allocations() {
        let mut dl = DisplayList::new();
        dl.fill(r(0., 0., 20., 20.), WHITE, Corners::default());
        dl.push_clip(NO_CLIP);
        dl.begin_layer(NO_CLIP);
        let caps = (
            dl.cmds.capacity(),
            dl.clips.capacity(),
            dl.layers.capacity(),
        );
        dl.reset();
        assert_eq!(
            caps,
            (
                dl.cmds.capacity(),
                dl.clips.capacity(),
                dl.layers.capacity()
            )
        );
        assert!(dl.cmds.is_empty());
        assert_eq!(dl.clip(), NO_CLIP);
    }
    #[test]
    fn geometry_color_font() {
        assert_eq!(
            intersect(r(0., 0., 10., 10.), r(5., 5., 10., 10.)),
            r(5., 5., 5., 5.)
        );
        assert!(!overlaps(r(0., 0., 5., 5.), r(5., 0., 5., 5.)));
        assert_eq!(hex("#fff"), WHITE);
        assert!(valid_hex("#aBcDeF80"));
        assert!(!valid_hex("#abcd"));
        assert_eq!(hex("bad!"), TRANSPARENT);
        assert_eq!(new_font(14., FontOpts::default()).key.as_ref(), "400:14|");
    }
    #[test]
    fn round_clips() {
        let mut dl = DisplayList::new();
        dl.push_round_clip(r(0., 0., 100., 100.), 10.);
        dl.push_clip(r(-1., -1., 102., 102.));
        assert_eq!(dl.clip_radius(), 10.);
        dl.pop_clip();
        dl.push_round_clip(r(50., 0., 100., 100.), 5.);
        assert_eq!(dl.clip_radius(), 0.);
    }
    #[test]
    fn cmd_size_budget() {
        assert!(
            std::mem::size_of::<Cmd>() <= 256,
            "Cmd grew to {} bytes",
            std::mem::size_of::<Cmd>()
        );
        assert_eq!(std::mem::size_of::<Uniforms>(), 24);
    }
}
