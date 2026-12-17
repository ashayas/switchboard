//! Ports of render/atlas_test.go's atlas behaviour, driven the way the
//! renderer's emitText drives the atlas (fake device = counting uploads).
mod common;
use common::*;
use caution_text::*;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct FakeDev {
    texels: usize,
    blank: usize,
    glyphs: usize,
    written_rows: usize,
    tex: Vec<u8>,
}

struct R {
    shaper: Shaper,
    atlas: Atlas,
    dev: Arc<Mutex<FakeDev>>,
    pending: Vec<Glyph>,
}

impl R {
    fn new() -> R {
        let reg = Registry::new();
        let dev = Arc::new(Mutex::new(FakeDev { tex: vec![0; ATLAS_SIZE * ATLAS_SIZE * 4], ..Default::default() }));
        R { shaper: Shaper::new(reg.clone()), atlas: Atlas::new(reg), dev, pending: Vec::new() }
    }
    // upload dirty rows, then "draw" pending quads by sampling the device texture
    fn flush(&mut self) {
        let (y0, y1) = self.atlas.take_dirty();
        let mut d = self.dev.lock().unwrap();
        if y1 > y0 {
            let st = ATLAS_SIZE * 4;
            d.tex[y0 * st..y1 * st].copy_from_slice(&self.atlas.pixels()[y0 * st..y1 * st]);
            d.written_rows += y1 - y0;
        }
        for g in self.pending.drain(..) {
            d.glyphs += 1;
            let mut ink = false;
            for y in g.y0..g.y1 {
                for x in g.x0..g.x1 {
                    d.texels += 1;
                    ink |= d.tex[(y as usize * ATLAS_SIZE + x as usize) * 4] != 0;
                }
            }
            if !ink {
                d.blank += 1;
            }
        }
    }
    fn text_at(&mut self, s: &str, size: f32, x: f32) {
        let f = plain(size);
        let dpr = 1.0;
        let run = self.shaper.shape(&f, dpr, s);
        for g in &run.glyphs {
            let x_dev = (x + g.x) * dpr;
            let mut phase = ((x_dev - x_dev.floor()) * PHASES as f32).round() as i32;
            if phase >= PHASES {
                phase = 0;
            }
            let face = g.face.as_ref().unwrap();
            let glyph = match self.atlas.try_get(face, size, dpr, g.gid, phase) {
                Ok(g) => g,
                Err(NeedsReset) => {
                    self.flush();
                    self.atlas.reset();
                    self.atlas.try_get(face, size, dpr, g.gid, phase).unwrap()
                }
            };
            if let Some(gl) = glyph {
                self.pending.push(gl);
            }
        }
        self.flush();
    }
}

#[test]
fn atlas_reset() {
    let mut r = R::new();
    let mut size = 60.0;
    while size < 260.0 {
        r.text_at("abcdefghijklmnop", size, 4.0);
        size += 2.0;
    }
    let d = r.dev.lock().unwrap();
    assert!(d.texels >= 2 * ATLAS_SIZE * ATLAS_SIZE, "drew {} glyph texels, not enough to fill the atlas twice", d.texels);
    assert_eq!(d.blank, 0, "{} of {} glyph quads sampled cleared atlas space", d.blank, d.glyphs);
}

#[test]
fn atlas_reset_callback_path() {
    // Go's OnReset path: get() resets by itself after calling on_reset
    let reg = Registry::new();
    let mut s = Shaper::new(reg.clone());
    let mut a = Atlas::new(reg);
    let resets = Arc::new(Mutex::new(0));
    let r2 = resets.clone();
    a.on_reset = Some(Box::new(move || *r2.lock().unwrap() += 1));
    let mut size = 60.0;
    while size < 260.0 {
        let f = plain(size);
        for g in &s.shape(&f, 1.0, "abcdefghijklmnop").glyphs {
            assert!(a.get(g.face.as_ref().unwrap(), size, 1.0, g.gid, 0).is_some());
        }
        size += 2.0;
    }
    assert!(*resets.lock().unwrap() >= 1);
}

#[test]
fn atlas_rows() {
    let mut r = R::new();
    r.text_at("first line", 14.0, 4.0);
    let before = r.dev.lock().unwrap().written_rows;
    r.text_at("QUVWXYZ", 14.0, 4.0);
    let got = r.dev.lock().unwrap().written_rows - before;
    assert!(got > 0 && got <= 40, "uploaded {got} atlas rows for one line of 14px glyphs");
    let (before, drawn) = { let d = r.dev.lock().unwrap(); (d.written_rows, d.glyphs) };
    r.text_at("QUVWXYZ", 14.0, 5.0);
    let d = r.dev.lock().unwrap();
    assert!(d.glyphs > drawn, "the moved text was not redrawn");
    assert_eq!(d.written_rows - before, 0, "uploaded rows for glyphs already in the atlas");
}

#[test]
fn dirty_rects_cover_new_glyphs() {
    let reg = Registry::new();
    let mut s = Shaper::new(reg.clone());
    let mut a = Atlas::new(reg);
    let mut rects = Vec::new();
    a.take_dirty_rects(&mut rects);
    assert_eq!(rects, vec![DirtyRect { x: 0, y: 0, w: ATLAS_SIZE as u32, h: ATLAS_SIZE as u32 }]);
    let f = plain(14.0);
    let run = s.shape(&f, 2.0, "ab");
    let mut gs = Vec::new();
    for g in &run.glyphs {
        gs.push(a.get(g.face.as_ref().unwrap(), 14.0, 2.0, g.gid, 1).unwrap());
    }
    a.take_dirty_rects(&mut rects);
    assert_eq!(rects.len(), 2);
    for (r, g) in rects.iter().zip(&gs) {
        assert_eq!((r.x as i32, r.y as i32, r.w as i32, r.h as i32), (g.x0, g.y0, g.w, g.h));
    }
    // hits don't dirty anything
    a.get(run.glyphs[0].face.as_ref().unwrap(), 14.0, 2.0, run.glyphs[0].gid, 1);
    a.take_dirty_rects(&mut rects);
    assert!(rects.is_empty());
    assert_eq!(a.take_dirty(), (0, 0));
}
