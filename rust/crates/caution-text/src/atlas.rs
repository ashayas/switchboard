//! Glyph atlas: shelf-packed coverage masks in one RGBA texture, reset when
//! full (port of terminal/text/atlas.go).
//!
//! GPU contract (for caution-gpu / wgpu):
//! - texture: [`ATLAS_SIZE`]² `Rgba8Unorm` (linear filtering); coverage is
//!   replicated into all four channels, exactly as Go uploads it;
//! - after a batch of [`Atlas::get`] calls, upload [`Atlas::take_dirty`]
//!   (a full-width row band, what Go uploads) or [`Atlas::take_dirty_rects`]
//!   (tight per-glyph rects) from [`Atlas::pixels`] with
//!   `bytes_per_row = ATLAS_SIZE * 4`;
//! - before the atlas resets, flush any batch that samples it: either set
//!   [`Atlas::on_reset`] (Go's `OnReset`) or use [`Atlas::try_get`], which
//!   returns [`NeedsReset`] instead of resetting on its own.
//! - lookups are a hash probe returning a `Copy` [`Glyph`]: no allocation.

use std::collections::HashMap;

use rustybuzz::ttf_parser::{GlyphId, OutlineBuilder};

use crate::face::Face;
use crate::raster::Rasterizer;
use crate::registry::Registry;
use crate::shaper::fmadd;

/// Atlas texture width and height in texels.
pub const ATLAS_SIZE: usize = 2048;

/// Subpixel x positions rasterised per glyph (quarter pixels).
pub const PHASES: i32 = 4;

/// An atlas entry. `x0..x1, y0..y1` is the texel rect; `bx, by` is the offset
/// of its top-left from the pen position in device pixels (y down).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Glyph {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
    pub w: i32,
    pub h: i32,
    pub bx: i32,
    pub by: i32,
    /// Colour glyph (sample as-is, don't tint). Always false: Noto Emoji is monochrome.
    pub colored: bool,
}

impl Glyph {
    /// Normalised texture coordinates `[u0, v0, u1, v1]`.
    pub fn uv(&self) -> [f32; 4] {
        let s = ATLAS_SIZE as f32;
        [self.x0 as f32 / s, self.y0 as f32 / s, self.x1 as f32 / s, self.y1 as f32 / s]
    }
}

/// A dirty texel rectangle to upload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Returned by [`Atlas::try_get`] when the atlas must be reset first (full,
/// or the registry changed). Flush pending draws, call [`Atlas::reset`], retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NeedsReset;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphKey {
    face: u32,
    size: u32,
    dpr: i32,
    gid: u16,
    phase: u8,
}

#[derive(Clone, Copy)]
enum Seg {
    Move(f32, f32),
    Line(f32, f32),
    Quad(f32, f32, f32, f32),
    Cube(f32, f32, f32, f32, f32, f32),
}

#[derive(Default)]
struct Outline(Vec<Seg>);

impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.push(Seg::Move(x, y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.push(Seg::Line(x, y));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.push(Seg::Quad(x1, y1, x, y));
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.push(Seg::Cube(x1, y1, x2, y2, x, y));
    }
    fn close(&mut self) {}
}

/// The glyph atlas (Go `text.Atlas`).
pub struct Atlas {
    pix: Vec<u8>,
    /// Called before the atlas clears itself (Go `OnReset`): flush draws that
    /// still sample the old contents.
    pub on_reset: Option<Box<dyn FnMut() + Send>>,

    dirty_y0: usize,
    dirty_y1: usize,
    dirty_rects: Vec<DirtyRect>,
    dirty_all: bool,

    reg: Registry,
    gen: u64,
    glyphs: HashMap<GlyphKey, Option<Glyph>>,
    x: i32,
    y: i32,
    row_h: i32,

    outline: Outline,
    ras: Rasterizer,
    mask: Vec<u8>,
}

impl Atlas {
    pub fn new(reg: Registry) -> Atlas {
        let gen = reg.gen();
        Atlas {
            pix: vec![0; ATLAS_SIZE * ATLAS_SIZE * 4],
            on_reset: None,
            dirty_y0: 0,
            dirty_y1: ATLAS_SIZE,
            dirty_rects: Vec::new(),
            dirty_all: true,
            reg,
            gen,
            glyphs: HashMap::new(),
            x: 1,
            y: 1,
            row_h: 0,
            outline: Outline::default(),
            ras: Rasterizer::default(),
            mask: Vec::new(),
        }
    }

    /// Texture size in texels (square).
    pub const fn texture_size(&self) -> (u32, u32) {
        (ATLAS_SIZE as u32, ATLAS_SIZE as u32)
    }

    /// RGBA8 texels, row stride `ATLAS_SIZE * 4`.
    pub fn pixels(&self) -> &[u8] {
        &self.pix
    }

    /// Takes the dirty row band `[y0, y1)` (empty when `y1 <= y0`), Go
    /// `TakeDirty`. Also clears the rect list.
    pub fn take_dirty(&mut self) -> (usize, usize) {
        let r = (self.dirty_y0, self.dirty_y1);
        self.dirty_y0 = 0;
        self.dirty_y1 = 0;
        self.dirty_rects.clear();
        self.dirty_all = false;
        r
    }

    /// Drains tight dirty rects into `out` (cleared first) and clears the row
    /// band. After a reset this is one full-texture rect.
    pub fn take_dirty_rects(&mut self, out: &mut Vec<DirtyRect>) {
        out.clear();
        if self.dirty_all {
            out.push(DirtyRect { x: 0, y: 0, w: ATLAS_SIZE as u32, h: ATLAS_SIZE as u32 });
        } else {
            out.extend_from_slice(&self.dirty_rects);
        }
        self.dirty_rects.clear();
        self.dirty_all = false;
        self.dirty_y0 = 0;
        self.dirty_y1 = 0;
    }

    fn mark_dirty(&mut self, y0: i32, y1: i32) {
        let y0 = y0.max(0) as usize;
        let y1 = (y1.max(0) as usize).min(ATLAS_SIZE);
        if self.dirty_y1 <= self.dirty_y0 {
            self.dirty_y0 = y0;
            self.dirty_y1 = y1;
            return;
        }
        self.dirty_y0 = self.dirty_y0.min(y0);
        self.dirty_y1 = self.dirty_y1.max(y1);
    }

    /// Looks up or rasterises a glyph (Go `Atlas.Get`). Resets the atlas
    /// (calling `on_reset` first) when it is full or the registry changed.
    /// `None` for glyphs without ink (spaces) or too large for the atlas.
    pub fn get(&mut self, face: &Face, size: f32, dpr: f32, gid: u16, phase: i32) -> Option<Glyph> {
        loop {
            match self.try_get(face, size, dpr, gid, phase) {
                Ok(g) => return g,
                Err(NeedsReset) => {
                    if self.gen != self.reg.gen() {
                        self.gen = self.reg.gen();
                    } else {
                        eprintln!("caution: glyph atlas full, resetting");
                    }
                    self.reset();
                }
            }
        }
    }

    /// Like [`get`](Self::get) but never resets on its own.
    pub fn try_get(&mut self, face: &Face, size: f32, dpr: f32, gid: u16, phase: i32) -> Result<Option<Glyph>, NeedsReset> {
        if self.gen != self.reg.gen() {
            return Err(NeedsReset);
        }
        let key = GlyphKey { face: face.id(), size: size.to_bits(), dpr: (dpr * 4.0) as i32, gid, phase: phase as u8 };
        if let Some(hit) = self.glyphs.get(&key) {
            return Ok(*hit);
        }

        self.outline.0.clear();
        let has = face.ttf().outline_glyph(GlyphId(gid), &mut self.outline).is_some();
        if !has || self.outline.0.is_empty() {
            self.glyphs.insert(key, None);
            return Ok(None);
        }

        // outlines are y-up
        let scale = size * dpr / face.upem() as f32;
        let off = phase as f32 / PHASES as f32;
        let tx = |x: f32, y: f32| (fmadd(x, scale, off), -y * scale);

        let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
        let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        let mut ext = |x: f32, y: f32| {
            let (x, y) = tx(x, y);
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        };
        for s in &self.outline.0 {
            match *s {
                Seg::Move(x, y) | Seg::Line(x, y) => ext(x, y),
                Seg::Quad(a, b, x, y) => {
                    ext(a, b);
                    ext(x, y)
                }
                Seg::Cube(a, b, c, d, x, y) => {
                    ext(a, b);
                    ext(c, d);
                    ext(x, y)
                }
            }
        }
        if !(max_x > min_x) || !(max_y > min_y) {
            self.glyphs.insert(key, None);
            return Ok(None);
        }

        let x0 = (min_x as f64).floor() as i32 - 1;
        let y0 = (min_y as f64).floor() as i32 - 1;
        let w = (max_x as f64).ceil() as i32 - x0 + 1;
        let h = (max_y as f64).ceil() as i32 - y0 + 1;
        let lim = ATLAS_SIZE as i32 - 2;
        if w > lim || h > lim {
            return Ok(None);
        }

        let (mut ax, mut ay, mut row_h) = (self.x, self.y, self.row_h);
        if ax + w + 1 > ATLAS_SIZE as i32 {
            ax = 1;
            ay += row_h + 1;
            row_h = 0;
        }
        if ay + h + 1 > ATLAS_SIZE as i32 {
            return Err(NeedsReset);
        }
        let (gx, gy) = (ax, ay);
        self.x = ax + w + 1;
        self.y = ay;
        self.row_h = row_h.max(h);

        let (fx0, fy0) = (x0 as f32, y0 as f32);
        let ras = &mut self.ras;
        ras.reset(w as usize, h as usize);
        let mut open = false;
        for s in &self.outline.0 {
            match *s {
                Seg::Move(x, y) => {
                    if open {
                        ras.close_path();
                    }
                    let (x, y) = tx(x, y);
                    ras.move_to(x - fx0, y - fy0);
                    open = true;
                }
                Seg::Line(x, y) => {
                    let (x, y) = tx(x, y);
                    ras.line_to(x - fx0, y - fy0);
                }
                Seg::Quad(cx, cy, x, y) => {
                    let (cx, cy) = tx(cx, cy);
                    let (x, y) = tx(x, y);
                    ras.quad_to(cx - fx0, cy - fy0, x - fx0, y - fy0);
                }
                Seg::Cube(c1x, c1y, c2x, c2y, x, y) => {
                    let (c1x, c1y) = tx(c1x, c1y);
                    let (c2x, c2y) = tx(c2x, c2y);
                    let (x, y) = tx(x, y);
                    ras.cube_to(c1x - fx0, c1y - fy0, c2x - fx0, c2y - fy0, x - fx0, y - fy0);
                }
            }
        }
        if open {
            ras.close_path();
        }
        let (wu, hu) = (w as usize, h as usize);
        self.mask.clear();
        self.mask.resize(wu * hu, 0);
        ras.accumulate_src(&mut self.mask);

        for py in 0..hu {
            let row = (gy as usize + py) * ATLAS_SIZE + gx as usize;
            let src = &self.mask[py * wu..(py + 1) * wu];
            let dst = &mut self.pix[row * 4..(row + wu) * 4];
            for (px, &cov) in dst.chunks_exact_mut(4).zip(src) {
                px.copy_from_slice(&[cov; 4]);
            }
        }

        let g = Glyph { x0: gx, y0: gy, x1: gx + w, y1: gy + h, w, h, bx: x0, by: y0, colored: false };
        self.glyphs.insert(key, Some(g));
        self.mark_dirty(gy - 1, gy + h + 1);
        if !self.dirty_all {
            self.dirty_rects.push(DirtyRect { x: gx as u32, y: gy as u32, w: w as u32, h: h as u32 });
        }
        Ok(Some(g))
    }

    /// Clears every glyph (calling `on_reset` first) and marks the whole
    /// texture dirty (Go `Atlas.Reset`).
    pub fn reset(&mut self) {
        if let Some(cb) = self.on_reset.as_mut() {
            cb();
        }
        self.gen = self.reg.gen();
        self.glyphs.clear();
        self.pix.fill(0);
        self.x = 1;
        self.y = 1;
        self.row_h = 0;
        self.mark_dirty(0, ATLAS_SIZE as i32);
        self.dirty_all = true;
        self.dirty_rects.clear();
    }

    /// Number of cached entries (including inkless ones).
    pub fn len(&self) -> usize {
        self.glyphs.len()
    }
    pub fn is_empty(&self) -> bool {
        self.glyphs.is_empty()
    }
}
