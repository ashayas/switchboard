//! Port of measure.go: server-side text measurement using `caution-text`.

use crate::assets::font_bytes;
use crate::session::Session;
use crate::types::TextOpts;
use caution_gfx::{Font, FontOpts};
use caution_text::{parse_font, Registry, Shaper};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

struct Measurer {
    reg: Registry,
    shapers: HashMap<u64, Shaper>,
    pending: Vec<(String, String)>,
    seen: HashSet<(String, String)>,
}

impl Measurer {
    fn new() -> Self {
        Self {
            reg: Registry::new(),
            shapers: HashMap::new(),
            pending: Vec::new(),
            seen: HashSet::new(),
        }
    }
}

static MEASURER: Mutex<Option<Measurer>> = Mutex::new(None);

pub(crate) fn note_measure_font(family: &str, srcs: &[String]) {
    let mut g = MEASURER.lock().unwrap();
    let m = g.get_or_insert_with(Measurer::new);
    for src in srcs {
        let k = (family.to_string(), src.clone());
        if m.seen.insert(k.clone()) {
            m.pending.push(k);
        }
    }
}

fn measure_font_bytes(src: &str) -> Option<Arc<[u8]>> {
    if src.starts_with("data:") {
        return caution_wire::data_uri(src).ok().map(Arc::<[u8]>::from);
    }
    if let Some(key) = src.strip_prefix("/fonts/") {
        if let Some(b) = font_bytes(key) {
            return Some(Arc::<[u8]>::from(b.as_slice()));
        }
    }
    None
}

// the client rounds glyph advances to device pixels, so widths only match at
// the client's own scale, and retina is the common case before one connects
const FALLBACK_DPR: f64 = 2.0;

/// Measures `s` as the client would draw it at DPR 2 (Go `MeasureText`).
pub fn measure_text(s: &str, size: f64, opts: &TextOpts) -> (f64, f64) {
    measure_at(FALLBACK_DPR, "", "", &[], s, size, opts)
}

impl Session {
    /// Measures `s` using this session's current DPR and font defaults (Go `Session.MeasureText`).
    pub fn measure_text(&self, s: &str, size: f64, opts: &TextOpts) -> (f64, f64) {
        let st = self.0.st.borrow();
        let dpr = if st.dpr <= 0.0 { FALLBACK_DPR } else { st.dpr };
        let fb = st.font_fallback.as_deref().unwrap_or(&[]);
        measure_at(dpr, &st.font_ui, &st.font_mono, fb, s, size, opts)
    }
}

fn measure_at(
    dpr: f64,
    ui: &str,
    mono: &str,
    fallback: &[String],
    s: &str,
    size: f64,
    opts: &TextOpts,
) -> (f64, f64) {
    let mut g = MEASURER.lock().unwrap();
    let m = g.get_or_insert_with(Measurer::new);
    for (family, src) in std::mem::take(&mut m.pending) {
        let Some(data) = measure_font_bytes(&src) else {
            log::warn!(
                "caution: MeasureText cannot load {src} for {family:?}, so it measures with the fallback face"
            );
            continue;
        };
        if let Ok(ff) = parse_font(data) {
            m.reg.add(&family, ff);
        }
    }
    m.reg.set_defaults(ui, mono, fallback);
    let f = Font::new(
        size as f32,
        FontOpts {
            weight: opts.weight,
            italic: opts.italic,
            mono: opts.mono,
            family: opts.family.as_str().into(),
        },
    );
    // the shaper caches by dpr rounded to quarters, so nearby scales need their own
    let key = dpr.to_bits();
    if !m.shapers.contains_key(&key) {
        if m.shapers.len() >= 8 {
            m.shapers.clear();
        }
        m.shapers.insert(key, Shaper::new(m.reg.clone()));
    }
    let sh = m.shapers.get_mut(&key).unwrap();
    let r = sh.shape(&f, dpr as f32, s);
    (f64::from(r.width).ceil(), f64::from(r.ascent + r.descent).ceil())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;
    use base64::Engine as _;
    use serde_json::json;

    fn smallcaps_ttf() -> Vec<u8> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../caution-text/testdata/Go-Smallcaps.ttf");
        std::fs::read(&path).expect("read Go-Smallcaps.ttf")
    }

    #[test]
    fn measure_text_matches_shaper_across_dprs() {
        let caps_bytes = smallcaps_ttf();
        let s = Session::headless(crate::panel());
        s.add_font_data("Caps", [caps_bytes.clone()]);
        let caps_arc = Arc::<[u8]>::from(caps_bytes.as_slice());

        for dpr in [1.0f32, 1.25, 1.5, 2.0, 3.0] {
            let m = json!({
                "t": "ev",
                "ev": "resize",
                "value": {"w": 800.0, "h": 600.0, "dpr": dpr as f64},
                "seq": 1
            });
            s.inject(&m.to_string());
            let reg = Registry::new();
            reg.add("Caps", parse_font(caps_arc.clone()).unwrap());
            let mut sh = Shaper::new(reg);
            for family in ["", "Caps"] {
                for text in [
                    "Goal done",
                    "Right-click for Goal done · 12 sessions",
                    "naïve café 😀",
                ] {
                    for size in [11.0, 13.0, 13.5] {
                        let opts = TextOpts {
                            family: family.into(),
                            weight: 620,
                            ..Default::default()
                        };
                        let f = Font::new(
                            size as f32,
                            FontOpts {
                                family: family.into(),
                                weight: 620,
                                ..Default::default()
                            },
                        );
                        let run = sh.shape(&f, dpr, text);
                        let want_w = f64::from(run.width).ceil();
                        let want_h = f64::from(run.ascent + run.descent).ceil();
                        let (w, h) = s.measure_text(text, size, &opts);
                        assert_eq!(
                            (w, h),
                            (want_w, want_h),
                            "dpr {dpr} {family:?} {text:?} {size}: server {w}x{h}, client {want_w}x{want_h}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn measure_text_data_uri_and_session_defaults() {
        let caps_bytes = smallcaps_ttf();
        let uri = format!(
            "data:font/ttf;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&caps_bytes)
        );
        let s = Session::headless(crate::panel());
        s.add_font("CapsData", [uri]);
        s.set_fonts("CapsData", "", None::<&str>);

        let reg = Registry::new();
        reg.add("CapsData", parse_font(Arc::<[u8]>::from(caps_bytes.as_slice())).unwrap());
        reg.set_defaults("CapsData", "", &[] as &[&str]);
        let mut sh = Shaper::new(reg);
        let f = Font::new(14.0, FontOpts::default());
        let run = sh.shape(&f, 2.0, "Hello World");
        let want = (f64::from(run.width).ceil(), f64::from(run.ascent + run.descent).ceil());

        assert_eq!(s.measure_text("Hello World", 14.0, &TextOpts::default()), want);

        // Standalone measure_text uses DPR 2 and default Go face
        let mut sh_default = Shaper::new(Registry::new());
        let run_def = sh_default.shape(&f, 2.0, "Hello World");
        let want_def = (
            f64::from(run_def.width).ceil(),
            f64::from(run_def.ascent + run_def.descent).ceil(),
        );
        assert_eq!(measure_text("Hello World", 14.0, &TextOpts::default()), want_def);
    }
}
