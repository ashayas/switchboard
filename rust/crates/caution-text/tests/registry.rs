mod common;
use common::*;
use caution_text::*;

#[test]
fn family_styles() {
    let reg = Registry::new();
    reg.add("custom", parse(SMALLCAPS));
    reg.add("custom", parse(GOBOLD));
    reg.add("custom", parse(SMALLCAPS_ITALIC));
    let mut s = Shaper::new(reg);

    let only = Registry::new();
    only.add("sc", parse(SMALLCAPS));
    only.add("sci", parse(SMALLCAPS_ITALIC));
    let mut r = Shaper::new(only);

    let regular = width(&mut s, &fam("custom"), SAMPLE);
    assert_eq!(regular, width(&mut r, &fam("sc"), SAMPLE), "weight 400 must use the family's regular file");
    assert_ne!(regular, width(&mut s, &plain(14.0), SAMPLE), "the custom family shaped identically to the built-in face");
    let bold = width(&mut s, &font(14.0, 700, false, false, "custom"), SAMPLE);
    assert_eq!(bold, width(&mut s, &font(14.0, 700, false, false, ""), SAMPLE));
    assert_eq!(width(&mut s, &font(14.0, 600, false, false, "custom"), SAMPLE), bold);
    let italic = width(&mut s, &font(14.0, 700, true, false, "custom"), SAMPLE);
    assert_eq!(italic, width(&mut r, &fam("sci"), SAMPLE));
}

#[test]
fn variable_weight() {
    let reg = Registry::new();
    reg.add("var", variable_font());
    let mut s = Shaper::new(reg);
    let mut at = |w| width(&mut s, &font(14.0, w, false, false, "var"), SAMPLE);
    let (w400, w650, w700) = (at(400), at(650), at(700));
    assert!(w400 < w650 && w650 < w700, "widths must grow with weight: {w400} {w650} {w700}");
    assert_eq!(at(2000), at(900));
}

#[test]
fn unknown_family() {
    let mut s = Shaper::new(Registry::new());
    let f = font(14.0, 700, true, false, "nope");
    let run = s.shape(&f, 2.0, SAMPLE);
    assert_eq!(run.width, width(&mut s, &font(14.0, 700, true, false, ""), SAMPLE));
    for g in &run.glyphs {
        assert_eq!(g.face.as_ref(), Some(&go_face(&f)), "an unknown family must resolve to the built-in face");
    }
}

#[test]
fn missing_rune() {
    let reg = Registry::new();
    reg.add("var", variable_font());
    let mut s = Shaper::new(reg);
    let f = fam("var");
    let run = s.shape(&f, 2.0, "aα");
    assert_eq!(run.glyphs.len(), 2);
    assert_ne!(run.glyphs[0].face.as_ref(), Some(&go_face(&f)), "a covered rune must shape with the app face");
    assert_eq!(run.glyphs[1].face.as_ref(), Some(&go_face(&f)));
    assert_ne!(run.glyphs[1].gid, 0);
}

#[test]
fn default_family() {
    let reg = Registry::new();
    reg.add("var", variable_font());
    let mut s = Shaper::new(reg.clone());
    let (p, mono) = (plain(14.0), font(14.0, 0, false, true, ""));
    let (before, mono_before) = (width(&mut s, &p, SAMPLE), width(&mut s, &mono, SAMPLE));
    reg.set_defaults::<&str>("var", "", &[]);
    let got = width(&mut s, &p, SAMPLE);
    assert!(got != before && got == width(&mut s, &fam("var"), SAMPLE), "after set_defaults plain text shaped at {got}");
    assert_eq!(width(&mut s, &mono, SAMPLE), mono_before, "a ui default must leave mono text on its own default");
    reg.set_defaults::<&str>("", "", &[]);
    assert_eq!(width(&mut s, &p, SAMPLE), before);
}

#[test]
fn fallback_families() {
    let reg = Registry::new();
    reg.add("var", variable_font());
    let mut s = Shaper::new(reg.clone());
    let p = plain(14.0);
    assert_eq!(s.shape(&p, 2.0, "aب").glyphs[1].gid, 0, "without a fallback the Arabic letter should be tofu");
    reg.set_defaults("", "", &["var"]);
    let run = s.shape(&p, 2.0, "aب");
    assert_eq!(run.glyphs[0].face.as_ref(), Some(&go_face(&p)));
    assert!(run.glyphs[1].face.as_ref() != Some(&go_face(&p)) && run.glyphs[1].gid != 0);
}

#[test]
fn font_arrival() {
    let reg = Registry::new();
    let mut s = Shaper::new(reg.clone());
    let mut a = Atlas::new(reg.clone());
    let f = fam("late");
    let run = s.shape(&f, 2.0, SAMPLE);
    let g0 = &run.glyphs[0];
    assert!(a.get(g0.face.as_ref().unwrap(), f.size, 2.0, g0.gid, 0).is_some(), "no glyph rasterized");
    a.take_dirty();
    reg.add("late", variable_font());
    let after = s.shape(&f, 2.0, SAMPLE);
    assert_ne!(after.width, run.width, "a cached run survived the font's arrival");
    let g0 = &after.glyphs[0];
    a.get(g0.face.as_ref().unwrap(), f.size, 2.0, g0.gid, 0);
    let (y0, y1) = a.take_dirty();
    assert!(y1 > y0, "the atlas kept glyphs rasterized before the font arrived");
}
