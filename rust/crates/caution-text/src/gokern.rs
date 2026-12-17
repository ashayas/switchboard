//! go-text GPOS pair-kerning compatibility.
//!
//! go-text v0.3.4 (what Go caution shapes with) differs from HarfBuzz and
//! rustybuzz in two PairPos details, both of which change widths in large
//! fonts such as Inter:
//!
//! 1. Its per-subtable coverage digest (`setDigest.addRange`) returns early as
//!    soon as any one of its three bit masks saturates, so later coverage
//!    ranges never reach the other masks. The digest then has false
//!    negatives and whole kerning subtables are skipped for some first
//!    glyphs (in Inter: `V`, `T`, `r`, ... lose their class kerning).
//! 2. Its PairPos format 2 treats a second glyph that is absent from
//!    ClassDef2 (implicit class 0) as "not applied" and falls through to the
//!    next subtable, where HarfBuzz applies the class-0 record and stops.
//!
//! rustybuzz applies GPOS internally, so we re-evaluate each `kern` PairPos
//! lookup on adjacent glyph pairs twice, with HarfBuzz and with go-text
//! semantics, and hand the shaper the per-glyph advance difference.

use rustybuzz::ttf_parser::gpos::{Device, PairAdjustment, PositioningSubtable, ValueRecord};
use rustybuzz::ttf_parser::opentype_layout::{ClassDefinition, Coverage, LayoutTable};
use rustybuzz::ttf_parser::{GlyphId, Tag};

use crate::face::Face;

const SHIFTS: [u32; 3] = [4, 0, 6];
const MB1: u32 = 63;

/// go-text's (buggy) set digest.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct Digest([u64; 3]);

impl Digest {
    fn add(&mut self, g: u16) {
        for (m, s) in self.0.iter_mut().zip(SHIFTS) {
            *m |= 1u64 << ((g as u32 >> s) & MB1);
        }
    }

    fn add_range(&mut self, a: u16, b: u16) {
        // the go-text bug: bail if ANY mask is full (HarfBuzz: if ALL are)
        if self.0.iter().any(|&m| m == u64::MAX) {
            return;
        }
        for (m, s) in self.0.iter_mut().zip(SHIFTS) {
            let (a, b) = (a as u32, b as u32);
            if (b >> s).wrapping_sub(a >> s) >= MB1 {
                *m = u64::MAX;
            } else {
                let ma = 1u64 << ((a >> s) & MB1);
                let mb = 1u64 << ((b >> s) & MB1);
                let op = u64::from(mb < ma);
                *m |= mb.wrapping_add(mb.wrapping_sub(ma)).wrapping_sub(op);
            }
        }
    }

    fn may_have(&self, g: u16) -> bool {
        self.0.iter().zip(SHIFTS).all(|(&m, s)| m & (1u64 << ((g as u32 >> s) & MB1)) != 0)
    }

    fn collect(cov: &Coverage) -> Digest {
        let mut d = Digest::default();
        match cov {
            Coverage::Format1 { glyphs } => glyphs.into_iter().for_each(|g| d.add(g.0)),
            Coverage::Format2 { records } => records.into_iter().for_each(|r| d.add_range(r.start.0, r.end.0)),
        }
        d
    }
}

/// go-text ClassDef lookup: `None` when the glyph is not explicitly listed.
fn class_explicit(cd: &ClassDefinition, g: GlyphId) -> Option<u16> {
    match cd {
        ClassDefinition::Format1 { start, classes } => g.0.checked_sub(start.0).and_then(|i| classes.get(i)),
        ClassDefinition::Format2 { records } => records.range(g).map(|r| r.value),
        ClassDefinition::Empty => None,
    }
}

struct Sub {
    lookup: u16,
    index: u16,
    digest: Digest,
    /// Byte offset of this PairPos subtable in the raw GPOS table.
    raw: Option<usize>,
}

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    d.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}
fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    d.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// Raw offset of lookup `li`'s subtable `si` (resolving extensions).
fn raw_subtable(gpos: &[u8], li: u16, si: u16) -> Option<usize> {
    let ll = u16_at(gpos, 8)? as usize;
    let lo = ll + u16_at(gpos, ll + 2 + 2 * li as usize)? as usize;
    let kind = u16_at(gpos, lo)?;
    let so = lo + u16_at(gpos, lo + 6 + 2 * si as usize)? as usize;
    if kind == 9 {
        return Some(so + u32_at(gpos, so + 4)? as usize);
    }
    Some(so)
}

/// One value record from raw bytes: (x_advance, x_advance VariationIndex device).
struct RawValue {
    x_adv: i16,
    dev: Option<(u16, u16)>,
    nonzero: bool,
}

fn value_size(f: u16) -> usize {
    2 * (f & 0xFF).count_ones() as usize
}

fn read_value(d: &[u8], base: usize, at: usize, f: u16) -> Option<RawValue> {
    let mut o = at;
    let mut v = RawValue { x_adv: 0, dev: None, nonzero: false };
    for bit in 0..8 {
        if f & (1 << bit) == 0 {
            continue;
        }
        let raw = u16_at(d, o)?;
        o += 2;
        v.nonzero |= raw != 0;
        if bit == 2 {
            v.x_adv = raw as i16;
        }
        if bit == 6 && raw != 0 {
            let dv = base + raw as usize;
            if u16_at(d, dv + 4)? == 0x8000 {
                v.dev = Some((u16_at(d, dv)?, u16_at(d, dv + 2)?));
            }
        }
    }
    Some(v)
}

/// go-text's PairPos format 1 record for (coverage index, second glyph), with
/// device offsets resolved from the PairSet start (ttf-parser resolves them
/// two bytes off, so rustybuzz never sees format-1 variation deltas).
fn raw_pair1(gpos: &[u8], sub: usize, ci: u16, second: u16) -> Option<(RawValue, RawValue)> {
    let (f1, f2) = (u16_at(gpos, sub + 4)?, u16_at(gpos, sub + 6)?);
    let ps = sub + u16_at(gpos, sub + 10 + 2 * ci as usize)? as usize;
    let n = u16_at(gpos, ps)? as usize;
    let rec = 2 + value_size(f1) + value_size(f2);
    let (mut lo, mut hi) = (0usize, n);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let at = ps + 2 + mid * rec;
        let g = u16_at(gpos, at)?;
        if g == second {
            let v1 = read_value(gpos, ps, at + 2, f1)?;
            let v2 = read_value(gpos, ps, at + 2 + value_size(f1), f2)?;
            return Some((v1, v2));
        } else if g < second {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    None
}

/// The `kern` PairPos subtables of one face/script, in application order.
pub(crate) struct KernModel {
    lookups: Vec<Vec<Sub>>,
}

fn kern_lookups(t: &LayoutTable, script: Tag) -> Vec<u16> {
    let kern = Tag::from_bytes(b"kern");
    let sc = t
        .scripts
        .find(script)
        .or_else(|| t.scripts.find(Tag::from_bytes(b"DFLT")))
        .or_else(|| t.scripts.find(Tag::from_bytes(b"dflt")))
        .or_else(|| t.scripts.find(Tag::from_bytes(b"latn")));
    let Some(sc) = sc else { return Vec::new() };
    let ls = sc.languages.find(Tag::from_bytes(b"ENG ")).or(sc.default_language);
    let Some(ls) = ls else { return Vec::new() };
    let mut out: Vec<u16> = Vec::new();
    for fi in ls.feature_indices {
        if let Some(f) = t.features.get(fi) {
            if f.tag == kern {
                out.extend(f.lookup_indices);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

impl KernModel {
    /// `None` when the face has no PairPos kerning for the script.
    pub(crate) fn build(face: &Face, script: Tag) -> Option<KernModel> {
        let t = face.ttf().tables().gpos?;
        let raw = face.ttf().raw_face().table(Tag::from_bytes(b"GPOS"));
        let mut lookups = Vec::new();
        for li in kern_lookups(&t, script) {
            let Some(l) = t.lookups.get(li) else { continue };
            let mut subs = Vec::new();
            for si in 0..l.subtables.len() {
                if let Some(PositioningSubtable::Pair(p)) = l.subtables.get::<PositioningSubtable>(si) {
                    let off = match p {
                        PairAdjustment::Format1 { .. } => raw.and_then(|g| raw_subtable(g, li, si)),
                        PairAdjustment::Format2 { .. } => None,
                    };
                    subs.push(Sub { lookup: li, index: si, digest: Digest::collect(&p.coverage()), raw: off });
                }
            }
            if !subs.is_empty() {
                lookups.push(subs);
            }
        }
        (!lookups.is_empty()).then_some(KernModel { lookups })
    }

    /// Per glyph of an LTR sequence: the PairPos x-advance HarfBuzz applied
    /// (font units, `hb`) and what go-text applies, already scaled the way it
    /// scales (`go`, 26.6: truncated value + rounded variation delta).
    pub(crate) fn diff(&self, face: &Face, gids: &[u16], scale: i32, hb: &mut Vec<f32>, go_px: &mut Vec<i32>) {
        hb.clear();
        hb.resize(gids.len(), 0.0);
        go_px.clear();
        go_px.resize(gids.len(), 0);
        let upem = face.upem() as i32;
        let f = face.ttf();
        let Some(gpos) = f.tables().gpos else { return };
        let gdef = f.tables().gdef;
        let coords = f.variation_coordinates();
        let is_mark = |g: u16| gdef.is_some_and(|d| d.glyph_class(GlyphId(g)) == Some(rustybuzz::ttf_parser::gdef::GlyphClass::Mark));
        let delta = |v: &ValueRecord| -> f32 {
            match v.x_advance_device {
                Some(Device::Variation(d)) if !coords.is_empty() => {
                    gdef.and_then(|g| g.glyph_variation_delta(d.outer_index, d.inner_index, coords)).unwrap_or(0.0)
                }
                _ => 0.0,
            }
        };
        let hb_val = |v: &ValueRecord| v.x_advance as f32 + delta(v);
        // go-text: emScaleX(int) truncates, the device delta goes through emScalef
        let go_val = |v: &ValueRecord| v.x_advance as i32 * scale / upem + (delta(v) * scale as f32 / upem as f32).round() as i32;
        let raw_gpos = f.raw_face().table(Tag::from_bytes(b"GPOS"));
        let go_raw = |v: &RawValue| -> i32 {
            let d = match v.dev {
                Some((o, i)) if !coords.is_empty() => gdef.and_then(|g| g.glyph_variation_delta(o, i, coords)).unwrap_or(0.0),
                _ => 0.0,
            };
            v.x_adv as i32 * scale / upem + (d * scale as f32 / upem as f32).round() as i32
        };
        let has2 = |v: &ValueRecord| v.x_advance != 0 || v.x_placement != 0 || v.x_advance_device.is_some() || v.x_placement_device.is_some();
        for subs in &self.lookups {
            let Some(l) = gpos.lookups.get(subs[0].lookup) else { continue };
            for go in [false, true] {
                let mut i = 0;
                while i + 1 < gids.len() {
                    let (a, b) = (gids[i], gids[i + 1]);
                    if is_mark(a) || is_mark(b) {
                        i += 1;
                        continue;
                    }
                    let mut applied = None;
                    let mut applied_go: Option<(i32, Option<i32>)> = None;
                    for s in subs {
                        let Some(PositioningSubtable::Pair(p)) = l.subtables.get::<PositioningSubtable>(s.index) else { continue };
                        let Some(ci) = p.coverage().get(GlyphId(a)) else { continue };
                        if go && !s.digest.may_have(a) {
                            continue;
                        }
                        if go {
                            if let (PairAdjustment::Format1 { .. }, Some(off), Some(g)) = (&p, s.raw, raw_gpos) {
                                if let Some((v1, v2)) = raw_pair1(g, off, ci, b) {
                                    applied_go = Some((go_raw(&v1), v2.nonzero.then(|| go_raw(&v2))));
                                    break;
                                }
                                continue;
                            }
                        }
                        let rec = match p {
                            PairAdjustment::Format1 { sets, .. } => sets.get(ci).and_then(|set| set.get(GlyphId(b))),
                            PairAdjustment::Format2 { classes, matrix, .. } => {
                                let c2 = if go { class_explicit(&classes.1, GlyphId(b)) } else { Some(classes.1.get(GlyphId(b))) };
                                match c2 {
                                    Some(c2) => matrix.get((classes.0.get(GlyphId(a)), c2)),
                                    None => None,
                                }
                            }
                        };
                        if let Some(r) = rec {
                            applied = Some(r);
                            break;
                        }
                    }
                    if let Some((v1, v2)) = applied_go {
                        go_px[i] += v1;
                        match v2 {
                            Some(v2) => {
                                go_px[i + 1] += v2;
                                i += 2;
                            }
                            None => i += 1,
                        }
                        continue;
                    }
                    match applied {
                        Some((v1, v2)) => {
                            if go {
                                go_px[i] += go_val(&v1);
                            } else {
                                hb[i] += hb_val(&v1);
                            }
                            if has2(&v2) {
                                if go {
                                    go_px[i + 1] += go_val(&v2);
                                } else {
                                    hb[i + 1] += hb_val(&v2);
                                }
                                i += 2;
                            } else {
                                i += 1;
                            }
                        }
                        None => i += 1,
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_bug_drops_late_ranges() {
        let mut d = Digest::default();
        d.add_range(0, 2000); // saturates the shift-0 and shift-4 masks
        d.add_range(3000, 3001);
        assert!(d.may_have(5));
        // a correct digest would contain 3000; go-text's does not
        assert!(!d.may_have(3000));
    }
}
