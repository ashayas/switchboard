//! Text shaping with a two-generation run cache (port of terminal/text/shaper.go).
//!
//! Go shapes with go-text's HarfBuzz port; we shape with rustybuzz and replay
//! go-text's segmentation (bidi → script → face fallback) and its pixel
//! scaling, so widths, clusters and glyph positions match Go.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use caution_gfx::Font;
use hashbrown::{Equivalent, HashMap};
use rustybuzz::ttf_parser::Tag;
use rustybuzz::{Direction, Language, ShapePlan, UnicodeBuffer};
use unicode_bidi::{BidiClass, BidiInfo};
use unicode_script::{Script, UnicodeScript};

use crate::face::{emoji_face, Face};
use crate::gokern::KernModel;
use crate::registry::Registry;
use crate::unicode::{ignore_face_change, lookup_delim_index, script_lang};

/// One positioned glyph. `x` is in logical pixels from the run origin;
/// `cluster` is the rune (char) index of the first rune of its cluster.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Placed {
    pub gid: u16,
    pub x: f32,
    pub cluster: usize,
    /// The face to rasterise with. `None` only in synthetic runs (tests/fakes).
    pub face: Option<Face>,
}

/// A shaped run in logical pixels (Go `text.Run`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    pub glyphs: Vec<Placed>,
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
}

/// Tab stops are every `TAB_SIZE` space widths.
pub const TAB_SIZE: f32 = 8.0;

/// The next tab stop strictly after `x` (Go `text.NextTabStop`).
pub fn next_tab_stop(x: f32, stop: f32) -> f32 {
    if stop <= 0.0 {
        return x;
    }
    ((x / stop) as i32 as f32 + 1.0) * stop
}

/// Shaped runs per cache generation (Go `cacheGen`).
pub const CACHE_GEN: usize = 4000;

/// `a*b + c` the way Go compiles it for the target: arm64 fuses into FMADD.
#[inline(always)]
pub(crate) fn fmadd(a: f32, b: f32, c: f32) -> f32 {
    #[cfg(target_arch = "aarch64")]
    {
        a.mul_add(b, c)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        a * b + c
    }
}

#[inline]
fn fixed2f(v: i32) -> f32 {
    v as f32 / 64.0
}

/// go-text harfbuzz `emScalef`: round(v * scale / upem), float32 math.
#[inline]
fn em_scalef(v: f32, scale: i32, upem: i32) -> i32 {
    (v * scale as f32 / upem as f32).round() as i32
}

// ---------------------------------------------------------------------------
// cache keys

struct RunKey {
    font: Arc<str>,
    dpr: i32,
    text: Box<str>,
}

struct KeyRef<'a> {
    font: &'a str,
    dpr: i32,
    text: &'a str,
}

fn hash_key<H: Hasher>(font: &str, dpr: i32, text: &str, h: &mut H) {
    font.hash(h);
    dpr.hash(h);
    text.hash(h);
}

impl Hash for RunKey {
    fn hash<H: Hasher>(&self, h: &mut H) {
        hash_key(&self.font, self.dpr, &self.text, h)
    }
}
impl Hash for KeyRef<'_> {
    fn hash<H: Hasher>(&self, h: &mut H) {
        hash_key(self.font, self.dpr, self.text, h)
    }
}
impl PartialEq for RunKey {
    fn eq(&self, o: &Self) -> bool {
        self.dpr == o.dpr && *self.font == *o.font && self.text == o.text
    }
}
impl Eq for RunKey {}
impl Equivalent<RunKey> for KeyRef<'_> {
    fn equivalent(&self, k: &RunKey) -> bool {
        self.dpr == k.dpr && self.font == &*k.font && self.text == &*k.text
    }
}

// ---------------------------------------------------------------------------
// segmentation (go-text shaping.Segmenter)

#[derive(Clone)]
pub(crate) struct Segment {
    pub start: usize,
    pub end: usize,
    pub rtl: bool,
    pub script: Script,
    pub face: Option<Face>,
}

fn strong(s: Script) -> bool {
    s != Script::Common && s != Script::Inherited
}

/// Splits `runes` into bidi runs the way go-text drives x/text/unicode/bidi:
/// the paragraph direction is auto-detected (P2/P3), only runes before the
/// first paragraph separator get levels, and the remainder joins the last run.
fn split_by_bidi(runes: &[char], text: &str, out: &mut Vec<Segment>) {
    let base = Segment { start: 0, end: runes.len(), rtl: false, script: Script::Common, face: None };
    if runes.is_empty() {
        out.push(base);
        return;
    }
    let mut cut = text.len();
    let mut n = runes.len();
    for (i, (bi, c)) in text.char_indices().enumerate() {
        if unicode_bidi::bidi_class(c) == BidiClass::B {
            cut = bi;
            n = i;
            break;
        }
    }
    if n == 0 {
        out.push(base);
        return;
    }
    // fast path: no RTL-capable characters means one LTR run
    let prefix = &text[..cut];
    if !prefix.chars().any(|c| {
        matches!(
            unicode_bidi::bidi_class(c),
            BidiClass::R | BidiClass::AL | BidiClass::RLE | BidiClass::RLO | BidiClass::RLI | BidiClass::AN
        )
    }) {
        out.push(base);
        return;
    }
    let info = BidiInfo::new(prefix, None);
    let para = &info.paragraphs[0];
    let levels = info.reordered_levels_per_char(para, para.range.clone());
    let mut prev_rtl = None;
    let mut prev_i = 0;
    for (i, lvl) in levels.iter().enumerate().take(n) {
        let rtl = lvl.is_rtl();
        if prev_rtl != Some(rtl) {
            if i > 0 {
                out.push(Segment { start: prev_i, end: i, rtl: prev_rtl.unwrap(), ..base.clone() });
            }
            prev_i = i;
            prev_rtl = Some(rtl);
        }
    }
    out.push(Segment { start: prev_i, end: runes.len(), rtl: prev_rtl.unwrap_or(false), ..base });
}

fn split_by_script(runes: &[char], input: &[Segment], out: &mut Vec<Segment>, stack: &mut Vec<(usize, Script)>) {
    for seg in input {
        let mut cur = seg.clone();
        cur.script = Script::Common;
        for i in seg.start..seg.end {
            let r = runes[i];
            let mut rs = r.script();
            let delim = if !strong(rs) { lookup_delim_index(r) } else { None };
            if let Some(di) = delim {
                if di % 2 == 0 {
                    stack.push((di, cur.script));
                } else {
                    let counterpart = di - 1;
                    let mut j = stack.len() as isize - 1;
                    while j >= 0 {
                        if stack[j as usize].0 == counterpart {
                            rs = stack[j as usize].1;
                            break;
                        }
                        j -= 1;
                    }
                    if j == -1 {
                        j = 0;
                    }
                    stack.truncate(j as usize);
                }
            }
            if !strong(rs) || rs == cur.script {
                continue;
            } else if cur.script == Script::Common {
                for e in stack.iter_mut() {
                    e.1 = rs;
                }
                cur.script = rs;
            } else {
                if i != seg.start {
                    cur.end = i;
                    out.push(cur.clone());
                }
                cur.start = i;
                cur.script = rs;
            }
        }
        cur.end = seg.end;
        out.push(cur);
    }
}

/// Emoji presentation selectors and keycaps force the emoji face on the rune
/// they modify (Go `emojiForced`).
fn emoji_forced(runes: &[char], out: &mut Vec<char>) {
    for (i, &r) in runes.iter().enumerate() {
        if r != '\u{FE0F}' && r != '\u{20E3}' {
            continue;
        }
        if i > 0 {
            out.push(runes[i - 1]);
            if runes[i - 1] == '\u{FE0F}' && i > 1 {
                out.push(runes[i - 2]);
            }
        }
    }
}

fn resolve_face<'a>(chain: &'a [Face], force: &[char], r: char) -> &'a Face {
    if force.contains(&r) && emoji_face().nominal_glyph(r).is_some() {
        // the emoji face is always the chain's last entry
        return chain.last().unwrap();
    }
    for face in chain {
        if face.nominal_glyph(r).is_some() {
            return face;
        }
    }
    &chain[0]
}

fn split_by_face(runes: &[char], input: &[Segment], chain: &[Face], force: &[char], out: &mut Vec<Segment>) {
    let primary = &chain[0];
    for seg in input {
        let mut cur = Segment { face: Some(primary.clone()), ..seg.clone() };
        for i in seg.start..seg.end {
            let r = runes[i];
            // the input already carries the primary face, so ignorable runes
            // always stay with the current run
            if ignore_face_change(r) {
                continue;
            }
            let sel = resolve_face(chain, force, r);
            if cur.face.as_ref() == Some(sel) {
                continue;
            }
            if i != seg.start {
                cur.end = i;
                out.push(cur.clone());
            }
            cur = Segment { start: i, face: Some(sel.clone()), ..seg.clone() };
        }
        cur.end = seg.end;
        out.push(cur);
    }
}

/// Visual order of logical segments: contiguous runs against the base
/// direction are reversed (Go `visualOrder`; deliberately not full UBA L2).
pub fn visual_order(rtl: &[bool], base_rtl: bool, out: &mut Vec<usize>) {
    let n = rtl.len();
    if n <= 1 {
        out.clear();
        if n == 1 {
            out.push(0);
        }
        return;
    }
    let mut vi: Vec<usize> = (0..n).map(|i| if base_rtl { n - 1 - i } else { i }).collect();
    let swap = |vi: &mut Vec<usize>, mut lo: usize, mut hi: usize| {
        while lo < hi {
            vi.swap(lo, hi);
            lo += 1;
            hi -= 1;
        }
    };
    let mut start: Option<usize> = None;
    for (i, &r) in rtl.iter().enumerate() {
        if r == base_rtl {
            if let Some(s) = start.take() {
                swap(&mut vi, s, i - 1);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        swap(&mut vi, s, n - 1);
    }
    out.clear();
    out.resize(n, 0);
    for (logical, &visual) in vi.iter().enumerate() {
        out[visual] = logical;
    }
}

// ---------------------------------------------------------------------------

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct PlanKey {
    face: u32,
    rtl: bool,
    script: [u8; 4],
    lang: &'static str,
}

struct Shaped {
    glyphs: Vec<(u16, usize, i32, i32)>, // gid, cluster, x_advance (26.6), x_offset (26.6)
}

/// Shapes strings into [`Run`]s with a two-generation cache (Go `text.Shaper`).
pub struct Shaper {
    reg: Registry,
    gen: u64,
    cache: HashMap<RunKey, Arc<Run>>,
    old: HashMap<RunKey, Arc<Run>>,
    chains: HashMap<Arc<str>, Vec<Face>>,
    plans: HashMap<PlanKey, ShapePlan>,
    langs: HashMap<&'static str, Language>,
    // scratch
    runes: Vec<char>,
    segs_a: Vec<Segment>,
    segs_b: Vec<Segment>,
    delims: Vec<(usize, Script)>,
    force: Vec<char>,
    order: Vec<usize>,
    rtl: Vec<bool>,
    shaped: Vec<Shaped>,
    ctx: String,
    ubuf: Option<UnicodeBuffer>,
    kern: HashMap<(u32, [u8; 4]), Option<Arc<KernModel>>>,
    kern_gids: Vec<u16>,
    kern_hb: Vec<f32>,
    kern_go: Vec<i32>,
}

impl Shaper {
    pub fn new(reg: Registry) -> Shaper {
        let gen = reg.gen();
        Shaper {
            reg,
            gen,
            cache: HashMap::new(),
            old: HashMap::new(),
            chains: HashMap::new(),
            plans: HashMap::new(),
            langs: HashMap::new(),
            runes: Vec::new(),
            segs_a: Vec::new(),
            segs_b: Vec::new(),
            delims: Vec::new(),
            force: Vec::new(),
            order: Vec::new(),
            rtl: Vec::new(),
            shaped: Vec::new(),
            ctx: String::new(),
            ubuf: Some(UnicodeBuffer::new()),
            kern: HashMap::new(),
            kern_gids: Vec::new(),
            kern_hb: Vec::new(),
            kern_go: Vec::new(),
        }
    }

    pub fn registry(&self) -> &Registry {
        &self.reg
    }

    fn sync(&mut self) {
        let g = self.reg.gen();
        if self.gen != g {
            self.gen = g;
            self.cache.clear();
            self.old = HashMap::new();
            self.chains.clear();
            self.plans.clear();
            self.kern.clear();
        }
    }

    fn lookup(&mut self, font: &str, dpr: i32, text: &str) -> Option<Arc<Run>> {
        let k = KeyRef { font, dpr, text };
        if let Some(hit) = self.cache.get(&k) {
            return Some(hit.clone());
        }
        if self.old.is_empty() {
            return None;
        }
        let hit = self.old.get(&k)?.clone();
        self.put(RunKey { font: font.into(), dpr, text: text.into() }, hit.clone());
        Some(hit)
    }

    fn put(&mut self, key: RunKey, run: Arc<Run>) {
        if self.cache.len() >= CACHE_GEN {
            self.old = std::mem::replace(&mut self.cache, HashMap::with_capacity(CACHE_GEN));
        }
        self.cache.insert(key, run);
    }

    /// Shapes `text` in font `f` at device pixel ratio `dpr`. Cached: a hit
    /// costs one hash lookup and an `Arc` clone, no allocation.
    pub fn shape(&mut self, f: &Font, dpr: f32, text: &str) -> Arc<Run> {
        self.sync();
        let dkey = (dpr * 4.0) as i32;
        if let Some(hit) = self.lookup(&f.key, dkey, text) {
            return hit;
        }
        let space = if text.as_bytes().contains(&b'\t') { Some(self.shape(f, dpr, " ")) } else { None };
        let run = Arc::new(self.shape_uncached(f, dpr, text, space.as_deref()));
        self.put(RunKey { font: f.key.clone(), dpr: dkey, text: text.into() }, run.clone());
        run
    }

    fn ensure_chain(&mut self, f: &Font) {
        if !self.chains.contains_key(&*f.key) {
            let mut v = Vec::new();
            self.reg.chain(f, &mut v);
            self.chains.insert(f.key.clone(), v);
        }
    }

    fn cached_lang(&mut self, lang_s: &'static str) -> Language {
        self.langs.entry(lang_s).or_insert_with(|| lang_s.parse().unwrap()).clone()
    }

    fn shape_uncached(&mut self, f: &Font, dpr: f32, text: &str, space: Option<&Run>) -> Run {
        self.ensure_chain(f);
        let primary = self.chains.get(&*f.key).unwrap()[0].clone();
        let size_dev = fmadd(f.size * dpr, 64.0, 0.5) as i32; // fixed.Int26_6
        let mut run = Run::default();

        if text.is_empty() {
            let (asc, desc, _, ok) = primary.h_extents();
            if ok {
                let scale = f.size * dpr / primary.upem() as f32;
                run.ascent = asc * scale / dpr;
                run.descent = -desc * scale / dpr;
            }
            return run;
        }

        // Fast path: printable ASCII covered by the primary face is guaranteed
        // to be a single LTR segment with no bidi/emoji/face splits.
        let mut ascii_fast = true;
        let mut has_alpha = false;
        for &byte in text.as_bytes() {
            if !(0x20..=0x7E).contains(&byte) || (byte != b' ' && !primary.has_ascii_glyph(byte)) {
                ascii_fast = false;
                break;
            }
            if byte.is_ascii_alphabetic() {
                has_alpha = true;
            }
        }
        if ascii_fast {
            return self.shape_ascii_single(&primary, dpr, size_dev, text, has_alpha);
        }

        self.runes.clear();
        self.runes.extend(text.chars());

        // segment: bidi → script → face
        let runes = std::mem::take(&mut self.runes);
        let mut a = std::mem::take(&mut self.segs_a);
        let mut b = std::mem::take(&mut self.segs_b);
        a.clear();
        b.clear();
        split_by_bidi(&runes, text, &mut a);
        self.delims.clear();
        split_by_script(&runes, &a, &mut b, &mut self.delims);
        self.force.clear();
        emoji_forced(&runes, &mut self.force);
        a.clear();
        {
            let chain = self.chains.get(&*f.key).unwrap();
            split_by_face(&runes, &b, chain, &self.force, &mut a);
        }

        // go-text sets the harfbuzz scale to the ceiled integer pixel size
        let px = (size_dev + 63) >> 6;
        let scale = px << 6;

        // shape each segment
        while self.shaped.len() < a.len() {
            self.shaped.push(Shaped { glyphs: Vec::new() });
        }
        for (i, seg) in a.iter().enumerate() {
            let face = seg.face.as_ref().unwrap();
            let upem = face.upem() as i32;
            let (asc, desc, _, ok) = face.h_extents();
            let (asc, desc) = if ok {
                (em_scalef(asc, scale, upem), em_scalef(desc, scale, upem))
            } else {
                let a = (scale as f32 * 0.8) as i32;
                (a, a - scale)
            };
            run.ascent = run.ascent.max(fixed2f(asc) / dpr);
            run.descent = run.descent.max(fixed2f(desc).abs() / dpr);
            let out = std::mem::replace(&mut self.shaped[i].glyphs, Vec::new());
            self.shaped[i].glyphs = self.shape_segment(&runes, seg, face, scale, out);
        }

        // lay out in visual order
        self.rtl.clear();
        self.rtl.extend(a.iter().map(|s| s.rtl));
        let mut order = std::mem::take(&mut self.order);
        visual_order(&self.rtl, false, &mut order);
        let total: usize = self.shaped[..a.len()].iter().map(|s| s.glyphs.len()).sum();
        run.glyphs.reserve_exact(total);
        let mut pen: i32 = 0;
        for &li in &order {
            let seg_face = a[li].face.as_ref().unwrap();
            for &(gid, cluster, adv, xoff) in &self.shaped[li].glyphs {
                if runes[cluster] == '\t' {
                    // fonts have no tab glyph and harfbuzz would draw .notdef
                    let sp = space.expect("tab without a shaped space");
                    let g0 = &sp.glyphs[0];
                    let x = fixed2f(pen) / dpr;
                    run.glyphs.push(Placed { gid: g0.gid, x, cluster, face: g0.face.clone() });
                    pen = fmadd(next_tab_stop(x, sp.width * TAB_SIZE) * dpr, 64.0, 0.5) as i32;
                    continue;
                }
                run.glyphs.push(Placed { gid, x: fixed2f(pen + xoff) / dpr, cluster, face: Some(seg_face.clone()) });
                pen += adv;
            }
        }
        run.width = fixed2f(pen) / dpr;

        self.order = order;
        self.segs_a = a;
        self.segs_b = b;
        self.runes = runes;
        run
    }

    fn shape_ascii_single(&mut self, face: &Face, dpr: f32, size_dev: i32, text: &str, has_alpha: bool) -> Run {
        let px = (size_dev + 63) >> 6;
        let scale = px << 6;
        let upem = face.upem() as i32;
        let (asc, desc, _, ok) = face.h_extents();
        let (asc, desc) = if ok {
            (em_scalef(asc, scale, upem), em_scalef(desc, scale, upem))
        } else {
            let a = (scale as f32 * 0.8) as i32;
            (a, a - scale)
        };
        let mut run = Run {
            glyphs: Vec::new(),
            width: 0.0,
            ascent: fixed2f(asc) / dpr,
            descent: fixed2f(desc).abs() / dpr,
        };

        let mut buf = self.ubuf.take().unwrap_or_default();
        buf.set_pre_context("");
        for (i, &byte) in text.as_bytes().iter().enumerate() {
            buf.add(byte as char, i as u32);
        }
        buf.set_post_context("");

        let dir = Direction::LeftToRight;
        let tag4 = if has_alpha { *b"Latn" } else { *b"Zyyy" };
        let script = rustybuzz::Script::from_iso15924_tag(Tag::from_bytes(&tag4));
        let lang = self.cached_lang("en");
        let key = PlanKey { face: face.id(), rtl: false, script: tag4, lang: "en" };
        let hb = face.hb();
        if !self.plans.contains_key(&key) {
            self.plans.insert(key, ShapePlan::new(hb, dir, script, Some(&lang), &[]));
        }
        buf.set_direction(dir);
        if let Some(s) = script {
            buf.set_script(s);
        }
        buf.set_language(lang);
        let plan = self.plans.get(&key).unwrap();
        let gb = rustybuzz::shape_with_plan(hb, plan, buf);

        let ot = [tag4[0].to_ascii_lowercase(), tag4[1], tag4[2], tag4[3]];
        let has_kern = {
            let model = self
                .kern
                .entry((face.id(), ot))
                .or_insert_with(|| KernModel::build(face, Tag::from_bytes(&ot)).map(Arc::new))
                .clone();
            if let Some(m) = model {
                self.kern_gids.clear();
                self.kern_gids.extend(gb.glyph_infos().iter().map(|i| i.glyph_id as u16));
                m.diff(face, &self.kern_gids, scale, &mut self.kern_hb, &mut self.kern_go);
                true
            } else {
                false
            }
        };

        let infos = gb.glyph_infos();
        let positions = gb.glyph_positions();
        run.glyphs.reserve_exact(infos.len());
        let mut pen: i32 = 0;
        for (k, (info, pos)) in infos.iter().zip(positions).enumerate() {
            let gid = info.glyph_id as u16;
            let (hb_kern, go_kern) = if has_kern {
                (self.kern_hb.get(k).copied().unwrap_or(0.0), self.kern_go.get(k).copied().unwrap_or(0))
            } else {
                (0.0, 0)
            };
            let adv = if pos.x_advance == 0 && hb_kern == 0.0 && go_kern == 0 {
                0
            } else {
                let (base_f, base_i) = face.h_advance_exact(gid);
                let rest = (pos.x_advance as f32 - base_i as f32 - hb_kern).round() as i32;
                em_scalef(base_f, scale, upem) + go_kern + rest * scale / upem
            };
            let xoff = em_scalef(pos.x_offset as f32, scale, upem);
            run.glyphs.push(Placed {
                gid,
                x: fixed2f(pen + xoff) / dpr,
                cluster: info.cluster as usize,
                face: Some(face.clone()),
            });
            pen += adv;
        }
        run.width = fixed2f(pen) / dpr;
        self.ubuf = Some(gb.clear());
        run
    }

    fn shape_segment(
        &mut self,
        runes: &[char],
        seg: &Segment,
        face: &Face,
        scale: i32,
        mut out: Vec<(u16, usize, i32, i32)>,
    ) -> Vec<(u16, usize, i32, i32)> {
        out.clear();
        let mut buf = self.ubuf.take().unwrap_or_default();
        // harfbuzz context: up to 5 runes either side
        if seg.start > 0 {
            self.ctx.clear();
            self.ctx.extend(runes[seg.start.saturating_sub(5)..seg.start].iter());
            buf.set_pre_context(&self.ctx);
        } else {
            buf.set_pre_context("");
        }
        for (i, &r) in runes.iter().enumerate().take(seg.end).skip(seg.start) {
            buf.add(r, i as u32);
        }
        if seg.end < runes.len() {
            self.ctx.clear();
            self.ctx.extend(runes[seg.end..(seg.end + 5).min(runes.len())].iter());
            buf.set_post_context(&self.ctx);
        } else {
            buf.set_post_context("");
        }

        let dir = if seg.rtl { Direction::RightToLeft } else { Direction::LeftToRight };
        let tag = seg.script.short_name().as_bytes();
        let tag4 = [tag[0], tag[1], tag[2], tag[3]];
        let script = rustybuzz::Script::from_iso15924_tag(Tag::from_bytes(&tag4));
        let lang_s = script_lang(seg.script.short_name()).unwrap_or("en");
        let lang = self.cached_lang(lang_s);
        let key = PlanKey { face: face.id(), rtl: seg.rtl, script: tag4, lang: lang_s };
        let hb = face.hb();
        if !self.plans.contains_key(&key) {
            self.plans.insert(key, ShapePlan::new(hb, dir, script, Some(&lang), &[]));
        }
        buf.set_direction(dir);
        if let Some(s) = script {
            buf.set_script(s);
        }
        buf.set_language(lang);
        let plan = self.plans.get(&key).unwrap();
        let gb = rustybuzz::shape_with_plan(hb, plan, buf);

        let upem = face.upem() as i32;
        // go-text kerning compatibility (see gokern.rs); LTR only
        self.kern_hb.clear();
        self.kern_go.clear();
        if !seg.rtl {
            let ot = [tag4[0].to_ascii_lowercase(), tag4[1], tag4[2], tag4[3]];
            let model = self
                .kern
                .entry((face.id(), ot))
                .or_insert_with(|| KernModel::build(face, Tag::from_bytes(&ot)).map(Arc::new))
                .clone();
            if let Some(m) = model {
                self.kern_gids.clear();
                self.kern_gids.extend(gb.glyph_infos().iter().map(|i| i.glyph_id as u16));
                m.diff(face, &self.kern_gids, scale, &mut self.kern_hb, &mut self.kern_go);
            }
        }
        for (k, (info, pos)) in gb.glyph_infos().iter().zip(gb.glyph_positions()).enumerate() {
            let gid = info.glyph_id as u16;
            let hb_kern = self.kern_hb.get(k).copied().unwrap_or(0.0);
            let go_kern = self.kern_go.get(k).copied().unwrap_or(0);
            let adv = if pos.x_advance == 0 && hb_kern == 0.0 && go_kern == 0 {
                0
            } else {
                // harfbuzz rounds the (unrounded, HVAR-varied) hmtx advance and
                // truncates the remaining GPOS adjustments
                let (base_f, base_i) = face.h_advance_exact(gid);
                let rest = (pos.x_advance as f32 - base_i as f32 - hb_kern).round() as i32;
                em_scalef(base_f, scale, upem) + go_kern + rest * scale / upem
            };
            let xoff = em_scalef(pos.x_offset as f32, scale, upem);
            out.push((gid, info.cluster as usize, adv, xoff));
        }
        self.ubuf = Some(gb.clear());
        out
    }
}
