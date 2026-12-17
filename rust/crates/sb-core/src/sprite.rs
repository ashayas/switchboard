//! Port of sprite.go (and spritesheet.go): the idle animations shown on tiles.
//! Settings-taking helpers take the fields they need (`sprites`, `sprites_off`,
//! theme tokens) until core-A's Settings lands.

use crate::style::{hex_rgb, Tokens};
use base64::Engine;
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap};
use std::f64::consts::PI;
use std::sync::OnceLock;


pub use crate::types::SpriteDef;

pub const SPRITE_W: usize = 48;
pub const SPRITE_H: usize = 10;
pub const SPRITE_SCALE: usize = 4;
pub const MAX_SPRITE_FRAMES: usize = 80;
/// The characters a sprite may use, in palette order.
pub const SPRITE_LETTERS: &str = "#+.awnrf";

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Canvas(pub [[u8; SPRITE_W]; SPRITE_H]);

impl Default for Canvas {
    fn default() -> Self {
        Canvas([[0; SPRITE_W]; SPRITE_H])
    }
}

impl Canvas {
    pub fn put(&mut self, x: i64, y: i64, ch: u8) {
        if ch == b' ' || x < 0 || y < 0 || x >= SPRITE_W as i64 || y >= SPRITE_H as i64 {
            return;
        }
        self.0[y as usize][x as usize] = ch;
    }

    pub fn draw<S: AsRef<str>>(&mut self, x: i64, y: i64, rows: &[S]) {
        for (dy, row) in rows.iter().enumerate() {
            for (dx, b) in row.as_ref().bytes().enumerate() {
                self.put(x + dx as i64, y + dy as i64, b);
            }
        }
    }

    pub fn at(&self, x: usize, y: usize) -> u8 {
        self.0[y][x]
    }
}

/// The theme token each sprite character paints with.
pub fn sprite_ink(ch: u8) -> Option<&'static str> {
    Some(match ch {
        b'#' => "ink",
        b'+' => "inkDim",
        b'.' => "inkFaint",
        b'a' => "accent",
        b'w' => "stWork",
        b'n' => "stNeed",
        b'r' => "stReady",
        b'f' => "stFail",
        _ => return None,
    })
}

#[derive(Clone, Debug)]
pub enum Paint {
    Builtin(fn(&mut Canvas, i64)),
    Custom(SpriteDef),
}

#[derive(Clone, Debug)]
pub struct Sprite {
    pub name: String,
    pub frames: i64,
    pub still: i64,
    pub paint: Paint,
}

impl Sprite {
    pub fn paint(&self, c: &mut Canvas, i: i64) {
        match &self.paint {
            Paint::Builtin(f) => f(c, i),
            Paint::Custom(d) => {
                if !d.frames.is_empty() {
                    let n = d.frames.len() as i64;
                    c.draw(0, 0, &d.frames[i.rem_euclid(n) as usize]);
                }
            }
        }
    }
}

pub fn custom_sprite(name: &str, d: &SpriteDef) -> Sprite {
    Sprite { name: name.to_string(), frames: d.frames.len() as i64, still: d.still, paint: Paint::Custom(d.clone()) }
}

/// The built-in sprites in order.
pub fn sprites() -> &'static [Sprite] {
    static S: OnceLock<Vec<Sprite>> = OnceLock::new();
    S.get_or_init(|| {
        let b = |name: &str, frames: i64, still: i64, f: fn(&mut Canvas, i64)| Sprite {
            name: name.into(),
            frames,
            still,
            paint: Paint::Builtin(f),
        };
        vec![
            b("switchboard", 64, 50, paint_switchboard),
            b("typist", typist_frames(), 0, paint_typist),
            b("teacup", 12, 0, paint_teacup),
            b("signal", 48, 12, paint_signal),
            b("robot", 48, 0, paint_robot),
            b("gears", 16, 0, paint_gears),
            b("planet", 40, 32, paint_planet),
            b("rocket", 32, 0, paint_rocket),
        ]
    })
}

pub fn builtin_sprite(name: &str) -> Option<&'static Sprite> {
    sprites().iter().find(|s| s.name == name)
}

/// A sprite by name, built-in first, then custom; else the first built-in and false.
pub fn sprite_named(custom: &BTreeMap<String, SpriteDef>, name: &str) -> (Sprite, bool) {
    if let Some(s) = builtin_sprite(name) {
        return (s.clone(), true);
    }
    if let Some(d) = custom.get(name) {
        if !d.frames.is_empty() {
            return (custom_sprite(name, d), true);
        }
    }
    (sprites()[0].clone(), false)
}

/// Names without `name`.
pub fn without_name(names: &[String], name: &str) -> Vec<String> {
    names.iter().filter(|n| *n != name).cloned().collect()
}

/// Renames custom sprites that collide with a built-in to "my <name>" (then
/// "my <name> 2", ...), carrying their off state along.
pub fn keep_custom_sprites(sprites_map: &mut BTreeMap<String, SpriteDef>, sprites_off: &mut Vec<String>) {
    let names: Vec<String> = sprites_map.keys().cloned().collect();
    for name in names {
        if builtin_sprite(&name).is_none() {
            continue;
        }
        let taken = |m: &BTreeMap<String, SpriteDef>, n: &str| m.contains_key(n) || builtin_sprite(n).is_some();
        let mut mine = format!("my {name}");
        let mut n = 2;
        while taken(sprites_map, &mine) {
            mine = format!("my {name} {n}");
            n += 1;
        }
        let d = sprites_map.remove(&name).unwrap_or_default();
        sprites_map.insert(mine.clone(), d);
        if sprites_off.contains(&name) {
            *sprites_off = without_name(sprites_off, &name);
            sprites_off.push(mine);
        }
    }
}

/// Built-in names in order, then custom names (with frames) sorted.
pub fn sprite_names(custom: &BTreeMap<String, SpriteDef>) -> Vec<String> {
    let mut names: Vec<String> = sprites().iter().map(|s| s.name.clone()).collect();
    let extra = custom.iter().filter(|(n, d)| builtin_sprite(n).is_none() && !d.frames.is_empty()).map(|(n, _)| n.clone());
    names.extend(extra); // BTreeMap keys are already sorted
    names
}

pub fn sprites_on(custom: &BTreeMap<String, SpriteDef>, off: &[String]) -> Vec<String> {
    sprite_names(custom).into_iter().filter(|n| !off.contains(n)).collect()
}

pub fn sprite_pool(custom: &BTreeMap<String, SpriteDef>, off: &[String]) -> Vec<String> {
    let on = sprites_on(custom, off);
    if !on.is_empty() {
        return on;
    }
    sprites().iter().map(|s| s.name.clone()).collect()
}

/// Turns a sprite on or off; refuses to turn off the last one that is on.
pub fn set_sprite_on(custom: &BTreeMap<String, SpriteDef>, off: &mut Vec<String>, name: &str, on: bool) -> bool {
    if !on && sprites_on(custom, off) == [name.to_string()] {
        return false;
    }
    *off = without_name(off, name);
    if !on {
        off.push(name.to_string());
    }
    true
}

/// A frame as text rows, trailing spaces and empty bottom rows trimmed.
pub fn sprite_text(sp: &Sprite, i: i64) -> Vec<String> {
    let mut c = Canvas::default();
    sp.paint(&mut c, i);
    let mut rows = Vec::with_capacity(SPRITE_H);
    let mut last = 0;
    for y in 0..SPRITE_H {
        let b: Vec<u8> = (0..SPRITE_W).map(|x| if c.0[y][x] != 0 { c.0[y][x] } else { b' ' }).collect();
        let s = String::from_utf8_lossy(&b).trim_end_matches(' ').to_string();
        if !s.is_empty() {
            last = y + 1;
        }
        rows.push(s);
    }
    rows.truncate(last);
    rows
}

fn smooth(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ri(x: f64) -> i64 {
    x.round() as i64
}

#[allow(clippy::too_many_arguments)]
fn curve(c: &mut Canvas, x0: f64, y0: f64, cx: f64, cy: f64, x1: f64, y1: f64, ch: u8) {
    for k in 0..=64 {
        let t = k as f64 / 64.0;
        let u = 1.0 - t;
        let x = u * u * x0 + 2.0 * u * t * cx + t * t * x1;
        let y = u * u * y0 + 2.0 * u * t * cy + t * t * y1;
        c.put(ri(x), ri(y), ch);
    }
}

const JACKS: [i64; 6] = [14, 18, 22, 26, 30, 34];
const PATCHES: [(usize, usize, u8); 3] = [(0, 3, b'a'), (4, 1, b'n'), (2, 5, b'r')];

fn paint_switchboard(c: &mut Canvas, i: i64) {
    for x in JACKS {
        c.draw(x - 1, 0, &[" . ", "", "+++"]);
    }
    for (k, &(from, to, ink)) in PATCHES.iter().enumerate() {
        let mut t = smooth((i - 2 - k as i64 * 14) as f64 / 8.0);
        if i >= 56 {
            t = 1.0 - smooth((i - 56) as f64 / 6.0);
        }
        if t == 0.0 {
            continue;
        }
        let (xa, xb) = (JACKS[from] as f64, JACKS[to] as f64);
        let xe = xa + (xb - xa) * t;
        let ye = 3.0 + 4.0 * (PI * t).sin();
        let low = (5.0 + (xe - xa).abs() / 6.0).min(8.5);
        curve(c, xa, 3.0, (xa + xe) / 2.0, 2.0 * low - (3.0 + ye) / 2.0, xe, ye, ink);
        if t < 1.0 {
            c.put(ri(xe), ri(ye), b'#');
            continue;
        }
        if i < 48 || i >= 56 || i % 4 < 2 {
            let lamp = String::from_utf8(vec![ink; 3]).unwrap();
            c.draw(JACKS[from] - 1, 0, &[&lamp]);
            c.draw(JACKS[to] - 1, 0, &[&lamp]);
        }
    }
}

const TYPED: [&str; 6] = ["aaa ##### #", "  ## ####", "  ##### ## ##", "a", "aaa #### ##", "  ###"];
const TYPED_PAUSE: i64 = 4;

fn typist_frames() -> i64 {
    TYPED.iter().map(|l| l.len() as i64 + TYPED_PAUSE).sum()
}

fn paint_typist(c: &mut Canvas, i: i64) {
    let (mut line, mut n) = (0usize, i);
    while n >= TYPED[line].len() as i64 + TYPED_PAUSE {
        n -= TYPED[line].len() as i64 + TYPED_PAUSE;
        line += 1;
    }
    let cur = TYPED[line].as_bytes();
    let typing = n < cur.len() as i64;
    let press = typing && cur[n as usize] != b' ';
    let n = n.min(cur.len() as i64);

    c.draw(
        22,
        0,
        &[
            "+++++++++++++++++",
            "+               +",
            "+               +",
            "+               +",
            "+               +",
            "+               +",
            "+++++++++++++++++",
            "       +++       ",
        ],
    );
    for r in 0..3usize {
        let mut l = TYPED[(line + TYPED.len() + r - 2) % TYPED.len()].as_bytes();
        if r == 2 {
            l = &cur[..n as usize];
        }
        for (x, &b) in l.iter().enumerate() {
            c.put(24 + x as i64, 1 + 2 * r as i64, b);
        }
    }
    if typing || i % 4 < 2 {
        c.put(24 + n, 5, b'w');
    }
    let eyes = if typing { " ++w+w " } else { " +w+w+ " };
    c.draw(9, 1, &["   +   ", " +++++ ", eyes, " +++++ ", "  +++  ", " +++++ "]);
    let (mut left, mut right) = (5, 5);
    if press {
        if n % 2 == 0 {
            left = 7;
        } else {
            right = 7;
        }
    }
    c.put(8, left - 1, b'+');
    c.put(8, left, b'+');
    c.put(16, right - 1, b'+');
    c.put(16, right, b'+');
    c.draw(7, 8, &["+.+.+.+.+.+"]);
    for x in 4..=42 {
        c.put(x, 9, b'.');
    }
    if press {
        c.put(8 + (n * 5) % 9 / 2 * 2, 8, b'#');
    }
}

const TEACUP: [&str; 5] = ["+++++++++  ", "+nnnnnnn+++", "+nnnnnnn+ +", " +nnnnn+++ ", "  +++++    "];

fn paint_teacup(c: &mut Canvas, i: i64) {
    c.draw(19, 4, &TEACUP);
    c.draw(17, 9, &["+++++++++++++"]);
    for (k, x) in [21i64, 23, 25].into_iter().enumerate() {
        let k = k as i64;
        let p = (i + k * 2) % 4;
        let w = (i / 2 + k) % 2;
        c.put(x + w, 3 - p, b'.');
    }
}

fn mirror(rows: &[&str]) -> Vec<String> {
    let w = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    rows.iter()
        .map(|r| {
            let mut b: Vec<u8> = format!("{r:<w$}").into_bytes();
            b.reverse();
            String::from_utf8(b).unwrap()
        })
        .collect()
}

fn arc(c: &mut Canvas, cx: f64, cy: f64, r: f64, dir: f64, ch: u8) {
    for y in 0..SPRITE_H {
        for x in 0..SPRITE_W {
            let (dx, dy) = (x as f64 - cx, y as f64 - cy);
            if dx * dir > 0.0 && dy.abs() <= dx.abs() * 0.8 && (dx.hypot(dy) - r).abs() < 0.5 {
                c.put(x as i64, y as i64, ch);
            }
        }
    }
}

const DISH: [&str; 8] = ["  ##   ", " #     ", "#  ++  ", " #     ", "  ##   ", " +     ", " +     ", "+++    "];

fn paint_signal(c: &mut Canvas, i: i64) {
    static BACK: OnceLock<Vec<String>> = OnceLock::new();
    let dish_back = BACK.get_or_init(|| mirror(&DISH));
    c.draw(10, 2, &DISH);
    c.draw(31, 2, dish_back);
    let (mut sent, mut back) = (b'.', b'.');
    for k in 0..3 {
        let r = (i - k * 3) as f64 * 2.0;
        if r > 1.0 && r < 17.0 {
            arc(c, 15.0, 4.0, r, 1.0, b'a');
        }
        let r = (i - 24 - k * 3) as f64 * 2.0;
        if r > 1.0 && r < 17.0 {
            arc(c, 32.0, 4.0, r, -1.0, b'r');
        }
    }
    if i < 8 {
        sent = b'a';
    } else if i < 22 {
        back = b'a';
    } else if i < 32 {
        back = b'r';
    } else if i < 46 {
        sent = b'r';
    }
    c.put(15, 4, sent);
    c.put(32, 4, back);
}

fn paint_robot(c: &mut Canvas, i: i64) {
    let (x, walking) = if i < 16 {
        (10 + i, true)
    } else if i < 24 {
        (25, false)
    } else if i < 40 {
        (25 - (i - 24), true)
    } else {
        (10, false)
    };
    let mut eyes = " +w+w+ ";
    if !walking {
        eyes = " +.+.+ ";
        let k = i % 8;
        c.put(x + 7 + k / 3, 3 - k / 3, b'.');
    }
    let legs = if walking && i % 2 == 1 { "  +++  " } else { " ++ ++ " };
    c.draw(x, 1, &["   +   ", " +++++ ", eyes, " +++++ ", "  +++  ", "+++++++", "  +++  ", "  + +  ", legs]);
}

fn paint_gears(c: &mut Canvas, i: i64) {
    let th = i as f64 * PI / 24.0;
    gear(c, 19, 5, th, b'a');
    gear(c, 28, 5, -th + PI / 6.0, b'+');
}

fn gear(c: &mut Canvas, cx: i64, cy: i64, th: f64, ch: u8) {
    let solid = |dx: f64, dy: f64| -> bool {
        let d = dx.hypot(dy);
        if !(1.6..=4.7).contains(&d) {
            return false;
        }
        if d <= 2.9 {
            return true;
        }
        (0..6).any(|k| {
            let a = th + k as f64 * PI / 3.0;
            (-dx * a.sin() + dy * a.cos()).abs() <= 1.0 && dx * a.cos() + dy * a.sin() > 0.0
        })
    };
    for y in cy - 5..=cy + 5 {
        for x in cx - 5..=cx + 5 {
            let mut n = 0;
            for sy in 0..4 {
                for sx in 0..4 {
                    if solid((x - cx) as f64 + (sx as f64 - 1.5) / 4.0, (y - cy) as f64 + (sy as f64 - 1.5) / 4.0) {
                        n += 1;
                    }
                }
            }
            if n >= 8 {
                c.put(x, y, ch);
            }
        }
    }
}

fn paint_planet(c: &mut Canvas, i: i64) {
    let (cx, cy) = (24i64, 5i64);
    let h = SPRITE_H as i64;
    let mut built = 10;
    if i < 30 {
        built = i / 3;
        for y in 0..h {
            c.put(17, y, b'.');
            c.put(31, y, b'.');
        }
        let mut x = 18;
        while x < 31 {
            c.put(x, 1, b'.');
            c.put(x, 9, b'.');
            x += 2;
        }
    }
    for y in h - built..h {
        for x in cx - 5..=cx + 5 {
            if ((x - cx) as f64).hypot((y - cy) as f64) > 4.4 {
                continue;
            }
            let ch = if (x * 7 + y * 3) % 5 < 2 { b'r' } else { b'a' };
            c.put(x, y, ch);
        }
    }
    if i < 30 {
        c.put(20 + i % 9, h - built - 1, b'#');
    } else if i % 4 < 2 {
        c.put(34, 1, b'#');
    }
}

const ROCKET: [&str; 5] = ["++          ", "+++######   ", " ##a##a####+", "+++######   ", "++          "];

fn paint_rocket(c: &mut Canvas, i: i64) {
    for k in 0..12i64 {
        let speed = 1 + k % 3;
        let x = 8 + ((k * 13 - i * speed) % 32 + 32) % 32;
        let ch = if speed == 3 { b'+' } else { b'.' };
        c.put(x, (k * 7 + 1) % SPRITE_H as i64, ch);
    }
    let x = 22i64;
    let y = if i % 16 >= 8 { 3 } else { 2 };
    for r in 0..5 {
        for dx in -6..ROCKET[0].len() as i64 {
            c.0[(y + r) as usize][(x + dx) as usize] = 0;
        }
    }
    c.draw(x, y, &ROCKET);
    let long = 3 + (i / 2) % 3;
    for dx in 1..=long {
        c.put(x - dx, y + 2, b"nnf"[(dx - 1).min(2) as usize]);
    }
    c.put(x - 1, y + 1, b"nf"[(i % 2) as usize]);
    c.put(x - 1, y + 3, b"fn"[(i % 2) as usize]);
    c.put(x - long - 1 - (i % 2), y + 2, b'.');
}

/// RGBA of each sprite character in a theme, plus a signature of the palette.
pub fn sprite_palette(tokens: &Tokens) -> (Vec<u8>, HashMap<u8, [u8; 4]>) {
    let mut cols = HashMap::new();
    for ch in SPRITE_LETTERS.bytes() {
        let tok = sprite_ink(ch).unwrap();
        let v = hex_rgb(tokens.get(tok).map(String::as_str).unwrap_or(""));
        let q = |f: f64| (f * 255.0 + 0.5) as u8;
        cols.insert(ch, [q(v[0]), q(v[1]), q(v[2]), 255]);
    }
    let mut sig = Vec::with_capacity(24);
    for ch in SPRITE_LETTERS.bytes() {
        sig.extend_from_slice(&cols[&ch][..3]);
    }
    (sig, cols)
}

/// Encodes RGBA pixels as a PNG.
pub fn encode_png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().expect("png header");
        wr.write_image_data(rgba).expect("png data");
    }
    out
}

type FrameCache = Mutex<HashMap<(Canvas, Vec<u8>), String>>;

/// Frame `i` of the named sprite as a scaled PNG data: URL, cached by pixels and palette.
pub fn sprite_frame(custom: &BTreeMap<String, SpriteDef>, tokens: &Tokens, name: &str, i: i64) -> String {
    static CACHE: OnceLock<FrameCache> = OnceLock::new();
    let (sig, cols) = sprite_palette(tokens);
    let (sp, _) = sprite_named(custom, name);
    let mut c = Canvas::default();
    sp.paint(&mut c, i);
    let key = (c, sig);
    let cache = CACHE.get_or_init(Default::default);
    let mut m = cache.lock();
    if let Some(u) = m.get(&key) {
        return u.clone();
    }
    let (w, h) = (SPRITE_W * SPRITE_SCALE, SPRITE_H * SPRITE_SCALE);
    let mut img = vec![0u8; w * h * 4];
    for y in 0..SPRITE_H {
        for x in 0..SPRITE_W {
            let ch = c.0[y][x];
            if ch == 0 {
                continue;
            }
            let col = cols.get(&ch).copied().unwrap_or([0, 0, 0, 0]);
            for dy in 0..SPRITE_SCALE {
                for dx in 0..SPRITE_SCALE {
                    let o = ((y * SPRITE_SCALE + dy) * w + x * SPRITE_SCALE + dx) * 4;
                    img[o..o + 4].copy_from_slice(&col);
                }
            }
        }
    }
    let u = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(encode_png(w as u32, h as u32, &img))
    );
    m.insert(key, u.clone());
    u
}

#[derive(serde::Serialize)]
struct SheetSprite {
    name: String,
    row: usize,
    frames: i64,
    still: i64,
}

#[derive(serde::Serialize)]
struct SheetIndex {
    #[serde(rename = "cellW")]
    cell_w: usize,
    #[serde(rename = "cellH")]
    cell_h: usize,
    #[serde(rename = "frameMs")]
    frame_ms: u64,
    palette: BTreeMap<String, String>,
    sprites: Vec<SheetSprite>,
}

/// spritesheet.go: writes dir/sprites.png and dir/sprites.js for the docs.
/// `frame_ms` is the busy animation's frame time (busyFrame in Go).
pub fn write_sprite_sheet(dir: &std::path::Path, tokens: &Tokens, frame_ms: u64) -> std::io::Result<()> {
    let (_, cols) = sprite_palette(tokens);
    let most = sprites().iter().map(|s| s.frames).max().unwrap_or(0) as usize;
    let (w, h) = (most * SPRITE_W, sprites().len() * SPRITE_H);
    let mut img = vec![0u8; w * h * 4];
    let mut idx = SheetIndex { cell_w: SPRITE_W, cell_h: SPRITE_H, frame_ms, palette: BTreeMap::new(), sprites: vec![] };
    for ch in SPRITE_LETTERS.bytes() {
        let c = cols[&ch];
        idx.palette.insert(sprite_ink(ch).unwrap().into(), format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]));
    }
    for (row, sp) in sprites().iter().enumerate() {
        for i in 0..sp.frames {
            let mut c = Canvas::default();
            sp.paint(&mut c, i);
            for y in 0..SPRITE_H {
                for x in 0..SPRITE_W {
                    let ch = c.0[y][x];
                    if ch != 0 {
                        let o = ((row * SPRITE_H + y) * w + i as usize * SPRITE_W + x) * 4;
                        img[o..o + 4].copy_from_slice(&cols[&ch]);
                    }
                }
            }
        }
        idx.sprites.push(SheetSprite { name: sp.name.clone(), row, frames: sp.frames, still: sp.still });
    }
    std::fs::write(dir.join("sprites.png"), encode_png(w as u32, h as u32, &img))?;
    let js = serde_json::to_string_pretty(&idx).map_err(std::io::Error::other)?;
    std::fs::write(dir.join("sprites.js"), format!("window.SPRITES = {js};\n"))
}


// ---- Animation files: pure parts of sprite_tools.go (claimed by core-C so gallery
// can live in sb-core; sb-mcp's sprite tools call these).

use serde_json::Value;

/// sprite_tools.go's buildSprite: validates an animation's name, frames and still frame.
pub fn build_sprite(title: &str, raw: &[Value], still_arg: Option<&Value>) -> Result<(String, SpriteDef), String> {
    let title = title.trim();
    if title.is_empty() {
        return Err("a name is required".into());
    }
    if builtin_sprite(title).is_some() {
        return Err(format!("{title} is a built-in animation; pick another name"));
    }
    let mut bad: Vec<String> = Vec::new();
    if raw.is_empty() || raw.len() > MAX_SPRITE_FRAMES {
        bad.push(format!("{} frames; a sprite has 1 to {}", raw.len(), MAX_SPRITE_FRAMES));
    }
    let mut frames: Vec<Vec<String>> = vec![Vec::new(); raw.len()];
    for (f, fr) in raw.iter().enumerate() {
        let Some(rows) = fr.as_array() else {
            bad.push(format!("frame {f} is not a list of rows"));
            continue;
        };
        if rows.len() > SPRITE_H {
            bad.push(format!("frame {f} has {} rows; at most {}", rows.len(), SPRITE_H));
        }
        for (r, row) in rows.iter().enumerate() {
            let Some(s) = row.as_str() else {
                bad.push(format!("frame {f} row {r} is not text"));
                continue;
            };
            if s.len() > SPRITE_W {
                bad.push(format!("frame {f} row {r} is {} wide; at most {}", s.len(), SPRITE_W));
            }
            let mut unknown: Vec<String> = Vec::new();
            for ch in s.chars() {
                let c = ch.to_string();
                if ch != ' ' && (ch as u32 > 0x7f || sprite_ink(ch as u8).is_none()) && !unknown.contains(&c) {
                    unknown.push(c);
                }
            }
            if !unknown.is_empty() {
                let letters: Vec<String> = SPRITE_LETTERS.chars().map(String::from).collect();
                bad.push(format!(
                    "frame {f} row {r} uses {}; use only {} or a space",
                    crate::style::go_quote(&unknown.join("")),
                    letters.join(" ")
                ));
            }
            frames[f].push(s.to_string());
        }
    }
    let mut still = 0i64;
    if let Some(v) = still_arg.filter(|v| !v.is_null()) {
        let f = v.as_f64();
        still = f.map(|f| f as i64).unwrap_or(0);
        let ok = matches!(f, Some(f) if still as f64 == f) && still >= 0 && still < raw.len().max(1) as i64;
        if !ok {
            bad.push(format!("still frame {} is not one of the frames", crate::style::go_sprint(v)));
        }
    }
    if !bad.is_empty() {
        return Err(bad.join("; "));
    }
    Ok((title.to_string(), SpriteDef { frames, still }))
}

/// Decodes an animation file: {"name", "still", "frames"}.
pub fn parse_sprite_file(data: &[u8]) -> Result<(String, SpriteDef), String> {
    let v: Value = serde_json::from_slice(data).map_err(|e| format!("not an animation file: {e}"))?;
    let Some(m) = v.as_object() else {
        return Err("not an animation file: json: cannot unmarshal into an animation file".into());
    };
    let name = match m.get("name") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => return Err("not an animation file: json: cannot unmarshal into field name of type string".into()),
    };
    let frames = match m.get("frames") {
        None | Some(Value::Null) => return Err("not an animation file: it has no \"frames\"".into()),
        Some(Value::Array(a)) => a,
        Some(_) => return Err("not an animation file: json: cannot unmarshal into field frames of type []interface {}".into()),
    };
    build_sprite(&name, frames, m.get("still"))
}

/// An animation as an animation file (pretty JSON, Go's field order).
pub fn export_sprite(custom: &BTreeMap<String, SpriteDef>, title: &str) -> Result<String, String> {
    let (sp, ok) = sprite_named(custom, title);
    if !ok {
        return Err(format!("no animation called {title}"));
    }
    let frames: Vec<Value> = (0..sp.frames)
        .map(|i| {
            let rows = sprite_text(&sp, i);
            if rows.is_empty() {
                Value::Null // Go marshals the nil slice of an empty frame as null
            } else {
                Value::from(rows)
            }
        })
        .collect();
    let name = serde_json::to_string(title).unwrap();
    let frames = serde_json::to_string_pretty(&Value::Array(frames)).unwrap().replace('\n', "\n  ");
    Ok(format!("{{\n  \"name\": {name},\n  \"still\": {},\n  \"frames\": {frames}\n}}", sp.still))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_frame_paints_inside_the_canvas() {
        for sp in sprites() {
            let mut any = false;
            for i in 0..sp.frames {
                let rows = sprite_text(sp, i);
                assert!(rows.len() <= SPRITE_H);
                any |= !rows.is_empty();
                for r in &rows {
                    assert!(r.bytes().all(|b| b == b' ' || sprite_ink(b).is_some()), "{} frame {i}: {r:?}", sp.name);
                }
            }
            assert!(any, "{} never paints", sp.name);
            assert!(sp.still < sp.frames);
        }
        assert_eq!(builtin_sprite("typist").unwrap().frames, 74);
    }

    /// testdata/sprites.txt was printed by the Go painters (spriteText of every frame).
    #[test]
    fn builtin_frames_match_go() {
        let mut want = String::new();
        for sp in sprites() {
            for i in 0..sp.frames {
                want.push_str(&format!("{} {i}\n", sp.name));
                for r in sprite_text(sp, i) {
                    want.push_str(&format!("|{r}\n"));
                }
            }
        }
        let go = include_str!("../testdata/sprites.txt");
        for (n, (a, b)) in go.lines().zip(want.lines()).enumerate() {
            assert_eq!(a, b, "line {}", n + 1);
        }
        assert_eq!(go.lines().count(), want.lines().count());
    }

    #[test]
    fn custom_sprites_round_trip_through_text() {
        let d = SpriteDef { frames: vec![vec!["#  ".into(), "".into(), " a".into()], vec![".".into()]], still: 1 };
        let sp = custom_sprite("blink", &d);
        assert_eq!(sprite_text(&sp, 0), vec!["#".to_string(), "".into(), " a".into()]);
        assert_eq!(sprite_text(&sp, 3), vec![".".to_string()]);
    }

    #[test]
    fn custom_sprites_named_like_builtins_are_kept_as_mine() {
        let mut m = BTreeMap::new();
        m.insert("rocket".to_string(), SpriteDef { frames: vec![vec!["#".into()]], still: 0 });
        m.insert("my rocket".to_string(), SpriteDef { frames: vec![vec!["+".into()]], still: 0 });
        let mut off = vec!["rocket".to_string()];
        keep_custom_sprites(&mut m, &mut off);
        assert_eq!(m.keys().collect::<Vec<_>>(), ["my rocket", "my rocket 2"]);
        assert_eq!(off, ["my rocket 2"]);
        let names = sprite_names(&m);
        assert_eq!(names.len(), 10);
        assert_eq!(names[8..], ["my rocket".to_string(), "my rocket 2".into()]);
    }

    #[test]
    fn the_last_sprite_cannot_be_turned_off() {
        let m = BTreeMap::new();
        let mut off: Vec<String> = sprites().iter().skip(1).map(|s| s.name.clone()).collect();
        assert!(!set_sprite_on(&m, &mut off, "switchboard", false));
        assert!(set_sprite_on(&m, &mut off, "robot", true));
        assert!(set_sprite_on(&m, &mut off, "switchboard", false));
        assert_eq!(sprite_pool(&m, &off), ["robot"]);
        off.push("robot".into());
        assert_eq!(sprite_pool(&m, &off).len(), 8);
    }

    #[test]
    fn frames_render_to_cached_png_urls() {
        let t = crate::style::themes()["Graphite"].clone();
        let a = sprite_frame(&BTreeMap::new(), &t, "rocket", 3);
        assert!(a.starts_with("data:image/png;base64,iVBOR"));
        assert_eq!(a, sprite_frame(&BTreeMap::new(), &t, "rocket", 3));
    }

    #[test]
    fn animation_files_round_trip_and_explain_errors() {
        let (name, d) = parse_sprite_file(br##"{"name":" Blink ","still":1,"frames":[["#"],[" a"]]}"##).unwrap();
        assert_eq!(name, "Blink");
        assert_eq!(d, SpriteDef { frames: vec![vec!["#".into()], vec![" a".into()]], still: 1 });
        let mut m = BTreeMap::new();
        m.insert(name.clone(), d.clone());
        let file = export_sprite(&m, "Blink").unwrap();
        assert_eq!(file, "{\n  \"name\": \"Blink\",\n  \"still\": 1,\n  \"frames\": [\n    [\n      \"#\"\n    ],\n    [\n      \" a\"\n    ]\n  ]\n}");
        assert_eq!(parse_sprite_file(file.as_bytes()).unwrap(), (name, d));
        assert_eq!(parse_sprite_file(br#"{"name":"x"}"#).unwrap_err(), "not an animation file: it has no \"frames\"");
        assert_eq!(parse_sprite_file(br##"{"name":"rocket","frames":[["#"]]}"##).unwrap_err(), "rocket is a built-in animation; pick another name");
        assert_eq!(
            parse_sprite_file(br##"{"name":"x","still":2.5,"frames":[["#xyx", 3], "row"]}"##).unwrap_err(),
            "frame 0 row 0 uses \"xy\"; use only # + . a w n r f or a space; frame 0 row 1 is not text; frame 1 is not a list of rows; still frame 2.5 is not one of the frames"
        );
        assert!(export_sprite(&BTreeMap::new(), "rocket").unwrap().contains("\"still\": 0"));
    }
}
