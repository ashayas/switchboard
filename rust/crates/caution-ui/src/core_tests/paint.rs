use caution_gfx::{self as gfx, Cmd, CmdKind};

use super::fixtures::*;
use crate::containers::ScrollView;
use crate::testutil::*;
use crate::ui::Ui;
use crate::widget::{Core, WidgetId, CULL_MARGIN};

const CULL_ROWS: usize = 300;
const CULL_ROW_H: f32 = 40.0;
const CULL_W: f32 = 400.0;
const CULL_H: f32 = 300.0;
const MAX_PAINTED: usize = (CULL_H / CULL_ROW_H) as usize + (2.0 * CULL_MARGIN / CULL_ROW_H) as usize + 2;

fn cull_scene() -> (Ui, WidgetId, Vec<WidgetId>) {
    let mut u = fake_ui();
    let sv = ScrollView::create(&mut u);
    let mut rows = Vec::new();
    for i in 0..CULL_ROWS {
        let row = panel_with(
            &mut u,
            Core { frame: Some(gfx::r(0.0, i as f32 * CULL_ROW_H, CULL_W, CULL_ROW_H)), ..Default::default() },
        );
        let l = u.create_with(
            TLabel { text: format!("row {i}") },
            Core { frame: Some(gfx::r(8.0, 10.0, 200.0, 18.0)), ..Default::default() },
        );
        u.add(row, l);
        u.add(sv, row);
        rows.push(row);
    }
    u.root = Some(sv);
    (u, sv, rows)
}

fn cframe(u: &mut Ui) -> Vec<Cmd> {
    u.build_frame(CULL_W, CULL_H).cmds.clone()
}

fn cmd_eq(a: &Cmd, b: &Cmd) -> bool {
    format!("{a:?}") == format!("{b:?}")
}

#[test]
fn cull_paint() {
    let (mut u, _, _) = cull_scene();
    let n = count(&cframe(&mut u), CmdKind::Text);
    assert!(n > 0 && n <= MAX_PAINTED, "painted {n} labels, want at most {MAX_PAINTED}");
}

#[test]
fn cull_fade() {
    let (mut u, sv, rows) = cull_scene();
    for &r in &rows {
        u.detach(r);
    }
    cframe(&mut u);
    for &r in &rows {
        u.add(sv, r);
    }
    u.note_structural();
    let n = count(&cframe(&mut u), CmdKind::LayerBegin);
    assert!(n > 0 && n <= MAX_PAINTED, "faded {n} rows, want at most {MAX_PAINTED}");
}

#[test]
fn cull_splice() {
    let (mut u, sv, _) = cull_scene();
    cframe(&mut u);
    for dy in [1000.0, 37.0, -400.0, 5000.0, -5000.0] {
        u.scroll_by(sv, dy);
        let spliced = cframe(&mut u);
        u.invalidate_all();
        let rebuilt = cframe(&mut u);
        assert_eq!(spliced.len(), rebuilt.len(), "after scrolling {dy}");
        assert!(spliced.iter().zip(&rebuilt).all(|(a, b)| cmd_eq(a, b)), "after scrolling {dy}: contents differ");
        assert!(count(&spliced, CmdKind::Text) > 0);
    }
}

#[test]
fn cull_reveal() {
    let (mut u, sv, rows) = cull_scene();
    cframe(&mut u);
    u.request_reveal(rows[200]);
    cframe(&mut u);
    assert!(u.downcast::<ScrollView>(sv).unwrap().scroller.scroll_y != 0.0);
    cframe(&mut u);
    assert!(gfx::overlaps(u.bounds(rows[200]), u.bounds(sv)));
}

#[test]
fn retained_reuse() {
    // Like Go: never-painted (culled) grandchildren keep their ancestors
    // "needs paint", so the scroll view re-runs but every visible row is copied.
    let (mut u, _, _) = cull_scene();
    cframe(&mut u);
    let a = cframe(&mut u);
    assert!(u.reused() + 1 >= a.len(), "reused {} of {}", u.reused(), a.len());
}

#[test]
fn layout_skip_skips() {
    let mut u = fake_ui();
    let root = panel(&mut u);
    let row = panel(&mut u);
    let cell = label(&mut u, "cell");
    u.add(root, row);
    u.add(row, cell);
    u.root = Some(root);
    u.build_frame(900.0, 600.0);
    u.build_frame(900.0, 600.0);
    let junk = gfx::r(-1.0, -2.0, -3.0, -4.0);
    u.set_bounds(cell, junk);
    u.build_frame(900.0, 600.0);
    assert_eq!(u.bounds(cell), junk, "a quiet frame re-laid-out a clean subtree");
    u.invalidate_widget(cell);
    u.build_frame(900.0, 600.0);
    assert_ne!(u.bounds(cell), junk);
}

/// Go TestPaintReuse: a spliced (retained) frame equals a full repaint.
#[test]
fn paint_reuse() {
    use crate::bench::{bench_tree, set_label};
    use crate::widgets::{ColorRef, Label};
    let (mut us, mut uf) = (real_ui(), real_ui());
    let (sr, sl) = bench_tree(&mut us, 20);
    let (fr, fl) = bench_tree(&mut uf, 20);
    us.root = Some(sr);
    uf.root = Some(fr);
    type Step = fn(&mut Ui, WidgetId);
    let steps: [Step; 6] = [
        |_, _| {},
        |u, l| set_label(u, l, "changed"),
        |u, l| set_label(u, l, "changed again, and much longer than before"),
        |u, l| {
            u.with::<Label, _>(l, |w, _| w.color = ColorRef::Token(crate::theme::TokenRef::Builtin(crate::T::Accent)));
        },
        |u, l| {
            let p = u.parent(l).unwrap();
            u.core_mut(p).unwrap().bounds.x += 5.0;
        },
        |u, l| set_label(u, l, "x"),
    ];
    for (i, step) in steps.iter().enumerate() {
        step(&mut us, sl);
        step(&mut uf, fl);
        us.invalidate_widget(sl);
        uf.invalidate_widget(fl);
        let ds = us.build_frame(900.0, 600.0).cmds.clone();
        uf.invalidate_all();
        let df = uf.build_frame(900.0, 600.0).cmds.clone();
        assert_eq!(ds.len(), df.len(), "step {i}");
        for (j, (a, b)) in ds.iter().zip(&df).enumerate() {
            assert!(gfx::cmd_equal(a, b), "step {i}: command {j} differs\n{a:?}\n{b:?}");
        }
        if i > 0 {
            assert!(us.reused() > 0, "step {i}: nothing reused");
        }
    }
}

#[test]
fn clean_fast_reuse_matches_full_and_invalidates_cleanly() {
    use crate::bench::{bench_tree, set_label};
    let mut u = real_ui();
    let (root, lbl) = bench_tree(&mut u, 10);
    u.root = Some(root);
    let f1 = u.build_frame(800.0, 600.0).cmds.clone();
    let f2 = u.build_frame(800.0, 600.0).cmds.clone();
    // Third frame exercises the double-buffer clean fast path.
    let f3 = u.build_frame(800.0, 600.0).cmds.clone();
    assert_eq!(f1.len(), f2.len());
    assert_eq!(f2.len(), f3.len());
    assert_eq!(u.reused(), f3.len());
    assert!(u.prev_frame().is_some_and(|p| p.cmds.len() == f3.len()));
    assert!(f1.iter().zip(&f3).all(|(a, b)| gfx::cmd_equal(a, b)));

    // Mutating a label breaks clean fast path and updates output.
    set_label(&mut u, lbl, "updated");
    let f4 = u.build_frame(800.0, 600.0).cmds.clone();
    assert!(text_at(&f4, "updated").is_some());

    // Mutating Core directly via core_mut breaks clean fast path too.
    u.build_frame(800.0, 600.0);
    u.build_frame(800.0, 600.0);
    let p = u.parent(lbl).unwrap();
    let old_x = u.bounds(p).x;
    u.core_mut(p).unwrap().bounds.x = old_x + 5.0;
    let f5 = u.build_frame(800.0, 600.0).cmds.clone();
    assert!(f5.iter().any(|c| c.kind == CmdKind::Rect && c.rect.x == old_x + 5.0));

    // set_disabled breaks clean fast path too.
    u.build_frame(800.0, 600.0);
    u.build_frame(800.0, 600.0);
    u.set_disabled(p, true);
    let f6 = u.build_frame(800.0, 600.0).cmds.clone();
    assert!(count(&f6, CmdKind::LayerBegin) > 0);
}
