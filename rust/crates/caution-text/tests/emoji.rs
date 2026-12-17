mod common;
use common::*;
use caution_text::*;

#[test]
fn emoji_fallback() {
    let mut s = Shaper::new(Registry::new());
    let run = s.shape(&plain(14.0), 2.0, "ok ✅🚀");
    let mut saw = 0;
    for g in &run.glyphs {
        if g.face.as_ref() == Some(emoji_face()) {
            saw += 1;
            assert_ne!(g.gid, 0, "emoji glyph shaped to .notdef despite fallback coverage");
        }
    }
    assert!(saw >= 2, "expected both emoji to shape with the fallback face, saw {saw}");
    assert_ne!(run.glyphs[0].face.as_ref(), Some(emoji_face()));
}

#[test]
fn emoji_sequence() {
    let mut s = Shaper::new(Registry::new());
    let run = s.shape(&plain(14.0), 2.0, "1️⃣");
    let inked = run.glyphs.iter().filter(|g| g.gid != 0).count();
    assert!(inked > 0, "keycap sequence produced no inked glyphs");
    assert!(inked <= 2, "keycap sequence broke apart: {inked} inked glyphs");
}

#[test]
fn emoji_atlas() {
    let reg = Registry::new();
    let mut s = Shaper::new(reg.clone());
    let mut a = Atlas::new(reg);
    let f = plain(14.0);
    let run = s.shape(&f, 2.0, "✅");
    assert_eq!(run.glyphs[0].face.as_ref(), Some(emoji_face()));
    let g = a.get(emoji_face(), f.size, 2.0, run.glyphs[0].gid, 0).expect("emoji glyph rasterized to nothing");
    assert!(g.w > 0 && g.h > 0);
    if let Some(p) = a.get(&go_face(&f), f.size, 2.0, run.glyphs[0].gid, 0) {
        assert!(!(p.x0 == g.x0 && p.y0 == g.y0), "atlas conflated emoji-face and primary-face GIDs");
    }
}
