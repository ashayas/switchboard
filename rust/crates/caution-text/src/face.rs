//! Font faces: parsed font data plus variation coordinates.
//!
//! Go's go-text keeps variation coords on the `*font.Face`, so each weight of a
//! variable font is its own Face over the shared Font. We do the same: a
//! [`Face`] is a cheap, reference-counted handle with a process-unique id. The
//! id is what the shaper cache and the glyph atlas key on (Go keys on the
//! `*font.Face` pointer).

use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

use caution_gfx::Font;
use rustybuzz::ttf_parser::{self, GlyphId, Tag};

/// Raw font bytes: either embedded (`&'static`) or shared heap data.
#[derive(Clone)]
pub(crate) enum FontData {
    Static(&'static [u8]),
    Shared(Arc<[u8]>),
}

impl FontData {
    fn bytes(&self) -> &[u8] {
        match self {
            FontData::Static(b) => b,
            FontData::Shared(b) => b,
        }
    }
}

static NEXT_FACE_ID: AtomicU32 = AtomicU32::new(1);

/// A font face at fixed variation coordinates. Cloning is an `Arc` bump;
/// equality and hashing use the face identity (like Go's `*font.Face`).
#[derive(Clone)]
pub struct Face(Arc<FaceInner>);

pub(crate) struct FaceInner {
    id: u32,
    // `hb` borrows from `_data`. Field order matters: `hb` drops first.
    hb: rustybuzz::Face<'static>,
    upem: u16,
    has_variations: bool,
    extents: (f32, f32, f32, bool),
    ascii_gid: [Option<u16>; 128],
    adv_cache: Box<[(f32, u16)]>,
    _data: FontData,
}

fn compute_h_extents(f: &ttf_parser::Face<'_>) -> (f32, f32, f32, bool) {
    let t = f.tables();
    let coords = f.variation_coordinates();
    let delta = |tag: &[u8; 4]| -> f32 {
        t.mvar.and_then(|m| m.metric_offset(Tag::from_bytes(tag), coords)).unwrap_or(0.0)
    };
    // go-text: USE_TYPO_METRICS (fsSelection bit 7) regardless of OS/2 version
    let typo = t.os2.filter(|_| fs_selection(f).is_some_and(|s| s & (1 << 7) != 0));
    let (a, d, g) = match typo {
        Some(o) => (o.typographic_ascender(), o.typographic_descender(), o.typographic_line_gap()),
        None => (t.hhea.ascender, t.hhea.descender, t.hhea.line_gap),
    };
    let asc = (a as f32 + delta(b"hasc")).abs();
    let desc = -(d as f32 + delta(b"hdsc")).abs();
    let gap = g as f32 + delta(b"hlgp");
    (asc, desc, gap, true)
}

fn compute_h_advance_exact(f: &ttf_parser::Face<'_>, has_variations: bool, gid: u16) -> (f32, u16) {
    let rounded = f.glyph_hor_advance(GlyphId(gid)).unwrap_or(0);
    if !has_variations {
        return (rounded as f32, rounded);
    }
    let coords = f.variation_coordinates();
    let t = f.tables();
    match (t.hmtx.and_then(|h| h.advance(GlyphId(gid))), t.hvar) {
        (Some(raw), Some(hvar)) => (raw as f32 + hvar.advance_offset(GlyphId(gid), coords).unwrap_or(0.0), rounded),
        _ => (rounded as f32, rounded),
    }
}

impl Face {
    pub(crate) fn new(data: FontData, weight: Option<f32>) -> Option<Face> {
        // SAFETY: the slice points into `data`, which is either 'static or an
        // `Arc<[u8]>` whose heap allocation never moves and which we keep alive
        // in the same struct, declared after (so dropped after) `hb`.
        let bytes: &'static [u8] = unsafe { std::mem::transmute::<&[u8], &'static [u8]>(data.bytes()) };
        let mut hb = rustybuzz::Face::from_slice(bytes, 0)?;
        if let Some(w) = weight {
            hb.set_variation(WGHT, w);
        }
        let upem = hb.units_per_em() as u16;
        let has_variations = !hb.variation_coordinates().is_empty();
        let extents = compute_h_extents(&hb);
        let mut ascii_gid = [None; 128];
        for b in 0u8..128 {
            ascii_gid[b as usize] = hb.glyph_index(b as char).map(|g| g.0);
        }
        let n_adv = (hb.number_of_glyphs() as usize).min(256);
        let mut adv_cache = Vec::with_capacity(n_adv);
        for g in 0..n_adv {
            adv_cache.push(compute_h_advance_exact(&hb, has_variations, g as u16));
        }
        Some(Face(Arc::new(FaceInner {
            id: NEXT_FACE_ID.fetch_add(1, Ordering::Relaxed),
            hb,
            upem,
            has_variations,
            extents,
            ascii_gid,
            adv_cache: adv_cache.into_boxed_slice(),
            _data: data,
        })))
    }

    /// Process-unique identity of this face.
    #[inline]
    pub fn id(&self) -> u32 {
        self.0.id
    }

    #[inline]
    pub fn upem(&self) -> u16 {
        self.0.upem
    }

    /// The rustybuzz face (derefs to `ttf_parser::Face`, with variations applied).
    #[inline]
    pub fn hb(&self) -> &rustybuzz::Face<'static> {
        &self.0.hb
    }

    /// The ttf-parser face (variations applied).
    #[inline]
    pub fn ttf(&self) -> &ttf_parser::Face<'static> {
        &self.0.hb
    }

    /// cmap lookup (go-text `Face.NominalGlyph`).
    #[inline]
    pub fn nominal_glyph(&self, c: char) -> Option<u16> {
        let u = c as u32;
        if u < 128 {
            return self.0.ascii_gid[u as usize];
        }
        self.ttf().glyph_index(c).map(|g| g.0)
    }

    #[inline]
    pub(crate) fn has_ascii_glyph(&self, b: u8) -> bool {
        self.0.ascii_gid[b as usize].is_some()
    }

    /// Horizontal font extents in font units: (ascender ≥ 0, descender ≤ 0,
    /// line gap), plus whether all three were found (go-text `FontHExtents`).
    #[inline]
    pub fn h_extents(&self) -> (f32, f32, f32, bool) {
        self.0.extents
    }

    /// (go-text's unrounded advance with HVAR deltas, ttf-parser's rounded
    /// advance as rustybuzz uses it), font units.
    #[inline]
    pub fn h_advance_exact(&self, gid: u16) -> (f32, u16) {
        if let Some(&v) = self.0.adv_cache.get(gid as usize) {
            return v;
        }
        compute_h_advance_exact(self.ttf(), self.0.has_variations, gid)
    }

    /// Unscaled horizontal advance (with variations), font units.
    #[inline]
    pub fn h_advance(&self, gid: u16) -> f32 {
        self.ttf().glyph_hor_advance(GlyphId(gid)).unwrap_or(0) as f32
    }
}

impl PartialEq for Face {
    fn eq(&self, other: &Self) -> bool {
        self.0.id == other.0.id
    }
}
impl Eq for Face {}
impl std::hash::Hash for Face {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.0.id.hash(h)
    }
}
impl fmt::Debug for Face {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Face#{}", self.0.id)
    }
}

pub(crate) const WGHT: Tag = Tag::from_bytes(b"wght");

/// Error returned by [`parse_font`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(pub String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "caution: font parse: {}", self.0)
    }
}
impl std::error::Error for ParseError {}

/// A parsed font file registered under a family (Go `text.FontFile`).
pub struct FontFile {
    data: FontData,
    pub(crate) italic: bool,
    pub(crate) min_w: i32,
    pub(crate) max_w: i32,
    pub(crate) variable: bool,
    faces: std::collections::HashMap<i32, Face>,
}

impl fmt::Debug for FontFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FontFile")
            .field("italic", &self.italic)
            .field("min_w", &self.min_w)
            .field("max_w", &self.max_w)
            .field("variable", &self.variable)
            .finish()
    }
}

/// Parses an OpenType/TrueType font (Go `text.ParseFont`).
pub fn parse_font(data: impl Into<Arc<[u8]>>) -> Result<FontFile, ParseError> {
    FontFile::parse(FontData::Shared(data.into()))
}

/// Parses embedded font bytes without copying them.
pub fn parse_static_font(data: &'static [u8]) -> Result<FontFile, ParseError> {
    FontFile::parse(FontData::Static(data))
}

impl FontFile {
    fn parse(data: FontData) -> Result<FontFile, ParseError> {
        let f = ttf_parser::Face::parse(data.bytes(), 0).map_err(|e| ParseError(e.to_string()))?;
        let mut w = f.tables().os2.map(|o| o.weight().to_number() as i32).unwrap_or(0);
        // go-text: fsSelection bit 0 (italic) or bit 9 (oblique), any OS/2 version
        let mut italic = fs_selection(&f).is_some_and(|s| s & 1 != 0 || s & (1 << 9) != 0);
        // go-text fills what OS/2 leaves out from the style name
        let style = style_name(&f).to_ascii_lowercase().replace([' ', '-', '_'], "");
        if !italic && (style.contains("italic") || style.contains("oblique")) {
            italic = true;
        }
        if w == 0 {
            w = infer_weight(&style).unwrap_or(400);
        }
        let mut ff = FontFile { data: data.clone(), italic, min_w: w, max_w: w, variable: false, faces: std::collections::HashMap::new() };
        for ax in f.variation_axes() {
            if ax.tag == WGHT {
                ff.variable = true;
                ff.min_w = ax.min_value as i32;
                ff.max_w = ax.max_value as i32;
            }
        }
        Ok(ff)
    }

    /// The face for `weight` (clamped to the wght axis for variable fonts).
    pub(crate) fn at(&mut self, weight: i32) -> Face {
        let w = if self.variable { weight.max(self.min_w).min(self.max_w) } else { self.min_w };
        if let Some(f) = self.faces.get(&w) {
            return f.clone();
        }
        let face = Face::new(self.data.clone(), self.variable.then_some(w as f32)).expect("font parsed once already");
        self.faces.insert(w, face.clone());
        face
    }

    pub(crate) fn distance(&self, weight: i32) -> i32 {
        if weight < self.min_w {
            self.min_w - weight
        } else if weight > self.max_w {
            weight - self.max_w
        } else {
            0
        }
    }

    pub fn italic(&self) -> bool {
        self.italic
    }
    /// (min, max) weight; equal for static fonts.
    pub fn weight_range(&self) -> (i32, i32) {
        (self.min_w, self.max_w)
    }
    pub fn is_variable(&self) -> bool {
        self.variable
    }
}

/// Raw OS/2 fsSelection.
fn fs_selection(f: &ttf_parser::Face) -> Option<u16> {
    let raw = f.raw_face().table(Tag::from_bytes(b"OS/2"))?;
    raw.get(62..64).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn style_name(f: &ttf_parser::Face) -> String {
    use ttf_parser::name_id;
    let get = |id: u16| -> String {
        f.names()
            .into_iter()
            .filter(|n| n.name_id == id)
            .find_map(|n| n.to_string())
            .unwrap_or_default()
    };
    let wws = fs_selection(f).is_some_and(|s| s & 256 != 0);
    let mut s = String::new();
    if !wws {
        s = get(name_id::WWS_SUBFAMILY);
    }
    if s.is_empty() {
        s = get(name_id::TYPOGRAPHIC_SUBFAMILY);
    }
    if s.is_empty() {
        s = get(name_id::SUBFAMILY);
    }
    s.trim().to_string()
}

fn infer_weight(style: &str) -> Option<i32> {
    // longest names first so "extrabold" wins over "bold"
    const W: &[(&str, i32)] = &[
        ("extralight", 200),
        ("ultralight", 200),
        ("extrabold", 800),
        ("ultrabold", 800),
        ("semibold", 600),
        ("demibold", 600),
        ("hairline", 100),
        ("regular", 400),
        ("medium", 500),
        ("black", 900),
        ("heavy", 900),
        ("light", 300),
        ("thin", 100),
        ("bold", 700),
        ("book", 400),
    ];
    W.iter().find(|(n, _)| style.contains(n)).map(|&(_, w)| w)
}

// ---------------------------------------------------------------------------
// Built-in Go faces and the embedded emoji face

static GO_REGULAR: &[u8] = include_bytes!("../fonts/go/Go-Regular.ttf");
static GO_ITALIC: &[u8] = include_bytes!("../fonts/go/Go-Italic.ttf");
static GO_MEDIUM: &[u8] = include_bytes!("../fonts/go/Go-Medium.ttf");
static GO_MEDIUM_ITALIC: &[u8] = include_bytes!("../fonts/go/Go-Medium-Italic.ttf");
static GO_BOLD: &[u8] = include_bytes!("../fonts/go/Go-Bold.ttf");
static GO_BOLD_ITALIC: &[u8] = include_bytes!("../fonts/go/Go-Bold-Italic.ttf");
static GO_MONO: &[u8] = include_bytes!("../fonts/go/Go-Mono.ttf");
static GO_MONO_ITALIC: &[u8] = include_bytes!("../fonts/go/Go-Mono-Italic.ttf");
static GO_MONO_BOLD: &[u8] = include_bytes!("../fonts/go/Go-Mono-Bold.ttf");
static GO_MONO_BOLD_ITALIC: &[u8] = include_bytes!("../fonts/go/Go-Mono-Bold-Italic.ttf");
static NOTO_EMOJI: &[u8] = include_bytes!("../fonts/NotoEmoji.ttf");

static GO_TTFS: [&[u8]; 10] = [
    GO_REGULAR,
    GO_ITALIC,
    GO_MEDIUM,
    GO_MEDIUM_ITALIC,
    GO_BOLD,
    GO_BOLD_ITALIC,
    GO_MONO,
    GO_MONO_ITALIC,
    GO_MONO_BOLD,
    GO_MONO_BOLD_ITALIC,
];

fn must_parse(ttf: &'static [u8]) -> Face {
    Face::new(FontData::Static(ttf), None).expect("caution: embedded font failed to parse")
}

/// The built-in Go face for a font's style (Go `goFace`). Faces are process
/// globals, so the same style always yields the same face identity.
pub fn go_face(f: &Font) -> Face {
    let idx = if f.mono {
        if f.weight >= 650 { 8 } else { 6 }
    } else if f.weight >= 650 {
        4
    } else if f.weight >= 500 {
        2
    } else {
        0
    } + usize::from(f.italic);
    static FACES: [OnceLock<Face>; 10] = [const { OnceLock::new() }; 10];
    FACES[idx].get_or_init(|| must_parse(GO_TTFS[idx])).clone()
}

/// The embedded Noto Emoji face (monochrome outlines, OFL).
pub fn emoji_face() -> &'static Face {
    static EMOJI: OnceLock<Face> = OnceLock::new();
    EMOJI.get_or_init(|| must_parse(NOTO_EMOJI))
}
