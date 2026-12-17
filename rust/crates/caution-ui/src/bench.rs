//! Frame benchmark scene and entry points (port of frame_bench_test.go),
//! public so caution-demo's criterion harness can use the same names:
//! BuildFrameFull / BuildFrameOneLabel / BuildFrameClean / LayoutOnly / PaintOnly.

use caution_gfx::{self as gfx, DisplayList};

use crate::containers::{Axis, ScrollView, Stack};
use crate::theme::{TokenRef, T};
use crate::ui::Ui;
use crate::widget::{Anchors, Core, SizeKind, StackSize, WidgetId};
use crate::widgets::{Button, ColorRef, Label, Panel};

/// Go `benchTree(rows)`: panel > scrollview > vstack of `rows` hstacks, each
/// with 4 rounded panels holding a label, plus a button. Returns (root, first label).
pub fn bench_tree(u: &mut Ui, rows: usize) -> (WidgetId, WidgetId) {
    let font = gfx::new_font(13.0, Default::default());
    let root = u.create(Panel { bg: Some(ColorRef::Token(TokenRef::Builtin(T::Bg))), ..Panel::new() });
    let sv = ScrollView::create(u);
    if let Some(c) = u.core_mut(sv) {
        c.anchors = Some(Anchors::fill(0.0));
    }
    u.add(root, sv);
    let mut inner = Stack::new(Axis::V);
    inner.padding = 8.0;
    let inner = u.create_with(
        inner,
        Core { anchors: Some(Anchors { left: Some(0.0), right: Some(0.0), top: Some(0.0), ..Default::default() }), ..Default::default() },
    );
    u.add(sv, inner);
    let mut first = None;
    for i in 0..rows {
        let row = u.create_with(
            Stack::new(Axis::H),
            Core { stack_size: StackSize { kind: SizeKind::Fixed, px: 34.0, weight: 0.0 }, ..Default::default() },
        );
        u.add(inner, row);
        for j in 0..4 {
            let p = u.create(Panel {
                bg: Some(ColorRef::Token(TokenRef::Builtin(T::Panel))),
                radius: gfx::corner_radius(6.0),
                ..Panel::new()
            });
            u.add(row, p);
            let l = u.create(Label::new(format!("row {i} cell {j}"), font.clone(), None));
            u.add(p, l);
            first.get_or_insert(l);
        }
        let b = u.create(Button::new(format!("Go {i}")));
        u.add(row, b);
    }
    (root, first.unwrap_or(root))
}

/// Go BenchmarkLayoutOnly body: relayout the root's kids at 1200x800.
pub fn layout_only(u: &mut Ui, root: WidgetId, w: f32, h: f32) {
    u.set_bounds(root, gfx::r(0.0, 0.0, w, h));
    u.with_widget(root, |wd, cx| wd.layout_children(cx, root));
}

/// Go BenchmarkPaintOnly body: full (non-reusing) paint of the tree into `dl`.
pub fn paint_only(u: &mut Ui, root: WidgetId, dl: &mut DisplayList) {
    dl.reset();
    u.paint_tree(root, dl, -1);
}

/// Set a label's text and invalidate it (BuildFrameOneLabel step).
pub fn set_label(u: &mut Ui, label: WidgetId, text: &str) {
    u.with::<Label, _>(label, |l, _| l.text = text.into());
    u.invalidate_widget(label);
}
