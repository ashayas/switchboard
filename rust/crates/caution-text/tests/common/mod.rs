#![allow(dead_code)]
use caution_gfx::{Font, FontOpts};
use caution_text::*;

pub fn font(size: f32, weight: i32, italic: bool, mono: bool, family: &str) -> Font {
    Font::new(size, FontOpts { weight, italic, mono, family: family.into() })
}
pub fn plain(size: f32) -> Font {
    font(size, 0, false, false, "")
}
pub fn fam(family: &str) -> Font {
    font(14.0, 0, false, false, family)
}
pub fn parse(data: &[u8]) -> FontFile {
    parse_font(data.to_vec()).unwrap()
}
pub fn variable_font() -> FontFile {
    parse(include_bytes!("../../testdata/Estedad-VF.ttf"))
}
pub const SMALLCAPS: &[u8] = include_bytes!("../../testdata/Go-Smallcaps.ttf");
pub const SMALLCAPS_ITALIC: &[u8] = include_bytes!("../../testdata/Go-Smallcaps-Italic.ttf");
pub const GOBOLD: &[u8] = include_bytes!("../../fonts/go/Go-Bold.ttf");
pub fn width(s: &mut Shaper, f: &Font, str: &str) -> f32 {
    s.shape(f, 2.0, str).width
}
pub const SAMPLE: &str = "Hamburgefonstiv 0123";
