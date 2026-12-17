mod common;
use common::*;
use caution_text::*;
use std::sync::Arc;

fn clusters(r: &Run) -> Vec<usize> {
    r.glyphs.iter().map(|g| g.cluster).collect()
}

#[test]
fn shape_latin() {
    let mut s = Shaper::new(Registry::new());
    let run = s.shape(&plain(14.0), 2.0, "Hello, world");
    assert!(!run.glyphs.is_empty() && run.width > 0.0);
    for i in 1..run.glyphs.len() {
        assert!(run.glyphs[i].cluster >= run.glyphs[i - 1].cluster, "latin clusters must ascend: {:?}", clusters(&run));
        assert!(run.glyphs[i].x >= run.glyphs[i - 1].x, "x positions must ascend: glyph {i}");
    }
}

#[test]
fn shape_hebrew() {
    let mut s = Shaper::new(Registry::new());
    let run = s.shape(&plain(14.0), 2.0, "שלום");
    assert_eq!(clusters(&run), vec![3, 2, 1, 0]);
    for i in 1..run.glyphs.len() {
        assert!(run.glyphs[i].x >= run.glyphs[i - 1].x, "x positions must still ascend visually: glyph {i}");
    }
}

#[test]
fn shape_bidi() {
    let mut s = Shaper::new(Registry::new());
    let run = s.shape(&plain(14.0), 2.0, "abc אבג def");
    assert_eq!(clusters(&run), vec![0, 1, 2, 3, 6, 5, 4, 7, 8, 9, 10]);
    assert!(run.width > 0.0);
}

#[test]
fn shape_scripts() {
    let mut s = Shaper::new(Registry::new());
    let text = "abc αβγ абв";
    let run = s.shape(&plain(14.0), 2.0, text);
    assert_eq!(run.glyphs.len(), text.chars().count());
    for (i, g) in run.glyphs.iter().enumerate() {
        assert_eq!(g.cluster, i, "LTR multi-script clusters must stay identity: {:?}", clusters(&run));
        assert_ne!(g.gid, 0, "glyph {i} is .notdef - Go fonts should cover it");
    }
}

#[test]
fn visual_order() {
    let cases: &[(&str, &[bool], &[usize])] = &[
        ("all LTR", &[false, false, false], &[0, 1, 2]),
        ("one RTL between", &[false, true, false], &[0, 1, 2]),
        ("two adjacent RTL swap", &[false, true, true, false], &[0, 2, 1, 3]),
        ("leading RTL pair", &[true, true, false], &[1, 0, 2]),
        ("all RTL", &[true, true, true], &[2, 1, 0]),
    ];
    let mut out = Vec::new();
    for (name, rtl, want) in cases {
        visual_order_for_test(rtl, false, &mut out);
        assert_eq!(&out[..], *want, "{name}");
    }
    visual_order_for_test(&[true, false, false, true], true, &mut out);
    assert_eq!(out, vec![3, 1, 2, 0]);
}

#[test]
fn style_faces() {
    let mut seen: Vec<(Face, String)> = Vec::new();
    for mono in [false, true] {
        for w in [400, 500, 700] {
            if mono && w == 500 {
                continue;
            }
            for italic in [false, true] {
                let name = format!("mono={mono} weight={w} italic={italic}");
                let face = go_face(&font(13.0, w, italic, mono, ""));
                if let Some((_, prev)) = seen.iter().find(|(f, _)| *f == face) {
                    panic!("{name} renders with the {prev} face");
                }
                seen.push((face, name));
            }
        }
    }
}

#[test]
fn shape_tab() {
    let mut s = Shaper::new(Registry::new());
    let f = plain(14.0);
    let space = s.shape(&f, 2.0, " ");
    let stop = space.width * TAB_SIZE;
    for (text, after, want) in [("a\tb", 2, stop), ("abc\td", 4, stop), ("\tx", 1, stop), ("a\t\tb", 3, 2.0 * stop)] {
        let run = s.shape(&f, 2.0, text);
        let runes: Vec<char> = text.chars().collect();
        let mut got = -1.0;
        for g in &run.glyphs {
            if g.cluster == after {
                got = g.x;
            }
            if runes[g.cluster] == '\t' {
                assert_eq!(g.gid, space.glyphs[0].gid, "{text:?}: tab drew the wrong glyph");
            }
        }
        assert!((got - want).abs() <= 0.01, "{text:?}: rune {after} at x={got}, want {want}");
    }
}

#[test]
fn shaper_evict() {
    let mut s = Shaper::new(Registry::new());
    let f = plain(14.0);
    let keep = s.shape(&f, 2.0, "keep");
    for i in 0..CACHE_GEN {
        s.shape(&f, 2.0, &i.to_string());
    }
    assert!(Arc::ptr_eq(&s.shape(&f, 2.0, "keep"), &keep), "entry from the previous generation was dropped");
    for i in 0..2 * CACHE_GEN {
        s.shape(&f, 2.0, &format!("x{i}"));
    }
    assert!(!Arc::ptr_eq(&s.shape(&f, 2.0, "keep"), &keep), "entry unused for two generations was kept");
}

#[test]
fn empty_text_has_metrics() {
    let mut s = Shaper::new(Registry::new());
    let r = s.shape(&plain(14.0), 2.0, "");
    assert!(r.glyphs.is_empty() && r.width == 0.0);
    assert!(r.ascent > 0.0 && r.descent > 0.0);
}
