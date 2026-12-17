use caution_term::{
    mouse::{self, Kind, Mouse},
    selection::{Pos, Selection},
    Emulator,
};
#[test]
fn double_click_and_drag_match_go() {
    let mut e = Emulator::new(20, 10);
    for i in 1..=60 {
        e.feed(format!("{i}\r\n").as_bytes());
    }
    e.feed(b"alpha beta\r\n");
    assert!(e.screen().contents().starts_with("53"));
    let top = e.top();
    let mut sel = Selection::default();
    sel.press(
        Pos {
            row: top + 8,
            col: 7,
        },
        2,
    );
    sel.extend(20, |p| e.screen().cell((p.row - top) as u16, p.col));
    sel.release();
    assert_eq!(sel.selected_text(&mut e), "beta");
    sel.press(
        Pos {
            row: top + 7,
            col: 0,
        },
        1,
    );
    sel.drag(Pos {
        row: top + 8,
        col: 4,
    });
    sel.release();
    assert_eq!(sel.selected_text(&mut e), "60\nalpha");
    e.scroll(5);
    assert!(e.screen().contents().starts_with("48"));
    assert_eq!(sel.selected_text(&mut e), "60\nalpha");
}
#[test]
fn selection_preserves_blank_lines() {
    let mut e = Emulator::new(10, 3);
    e.feed(b"\r\n\r\nx");
    let mut sel = Selection::default();
    sel.press(Pos { row: 0, col: 0 }, 1);
    sel.drag(Pos { row: 2, col: 0 });
    assert_eq!(sel.selected_text(&mut e), "\n\nx");
}
#[test]
fn sgr_mouse_release_and_override() {
    let mut e = Emulator::new(80, 24);
    e.feed(b"\x1b[?1002h\x1b[?1006h");
    let m = Mouse {
        kind: Kind::Press,
        x: 4,
        y: 2,
        button: 1,
        dy: 0,
        shift: false,
        ctrl: true,
    };
    let mut out = Vec::new();
    assert!(mouse::encode(e.screen(), m, &mut out));
    assert_eq!(out, b"\x1b[<16;5;3M");
    mouse::encode(
        e.screen(),
        Mouse {
            kind: Kind::Release,
            ..m
        },
        &mut out,
    );
    assert_eq!(out, b"\x1b[<16;5;3m");
    assert!(!mouse::encode(
        e.screen(),
        Mouse { shift: true, ..m },
        &mut out
    ));
}
#[test]
fn mouse_wheel_count_bounded() {
    let mut e = Emulator::new(80, 24);
    e.feed(b"\x1b[?1000h\x1b[?1006h");
    let mut out = Vec::new();
    mouse::encode(
        e.screen(),
        Mouse {
            kind: Kind::Wheel,
            x: 0,
            y: 0,
            button: 0,
            dy: -100,
            ctrl: false,
            shift: false,
        },
        &mut out,
    );
    assert_eq!(out, b"\x1b[<64;1;1M".repeat(10));
}
#[test]
fn effect_catalog_matches_go() {
    assert_eq!(caution_term::looks::EFFECTS.len(), 11);
    for (name, fx) in caution_term::LOOKS.iter().zip(caution_term::looks::EFFECTS) {
        assert_eq!(*name, fx.name);
        if *name != "None" {
            assert!(fx.frag.contains("vec4 effect(vec2 uv)"));
        }
    }
    assert!(caution_term::looks::EFFECTS[2]
        .frag
        .contains("vec3(0.30, 1.0, 0.45)"));
}
