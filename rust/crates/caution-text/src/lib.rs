//! Font registry, shaping, wrapping, glyph atlas (port of caution/terminal/text).
//!
//! - [`Registry`]: app font families + defaults + fallbacks over the embedded
//!   Go fonts and Noto Emoji (no system font discovery, same as Go).
//! - [`Shaper`]: rustybuzz shaping with go-text's segmentation and scaling,
//!   cached per (font key, dpr, text) in two generations of [`CACHE_GEN`].
//! - [`wrap`], [`wrap_ranges`], [`WrapCache`]: greedy wrap + incremental rewrap.
//! - [`Atlas`]: 2048² RGBA coverage atlas, 4 subpixel phases, reset-when-full,
//!   rasterised with a bit-exact port of golang.org/x/image/vector.

mod atlas;
mod face;
mod gokern;
pub mod raster;
mod registry;
mod shaper;
mod unicode;
mod wrap;

pub use atlas::{Atlas, DirtyRect, Glyph, NeedsReset, ATLAS_SIZE, PHASES};
pub use face::{emoji_face, go_face, parse_font, parse_static_font, Face, FontFile, ParseError};
pub use registry::Registry;
pub use shaper::{next_tab_stop, Placed, Run, Shaper, CACHE_GEN, TAB_SIZE};
pub use wrap::{wrap, wrap_ranges, Line, WrapCache};

#[doc(hidden)]
pub use shaper::visual_order as visual_order_for_test;

impl Shaper {
    /// Width, ascent and descent of `s` in logical pixels — what Switchboard's
    /// measure.go reads off `Shape(...)` (it measures at dpr 2).
    pub fn measure(&mut self, f: &caution_gfx::Font, dpr: f32, s: &str) -> (f32, f32, f32) {
        let r = self.shape(f, dpr, s);
        (r.width, r.ascent, r.descent)
    }
}
