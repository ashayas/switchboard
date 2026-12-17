//! Grid placement and sizing, ported from terminal/ui/grid.go.
//! The arena adapter snapshots only child ids; child measurements use Ui dispatch.
//! Unlike Go scratch slices, layout buffers are retained between passes.
use crate::containers::Align;
use crate::ui::Ui;
use crate::widget::{Size, SizeKind, Widget, WidgetId};
use caution_gfx::r;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GridTrack {
    pub kind: SizeKind,
    pub px: f32,
    pub weight: f32,
    pub align: Align,
}
#[derive(Clone, Copy, Debug)]
struct Placed {
    child: WidgetId,
    row: usize,
    col: usize,
    span: usize,
}
#[derive(Clone, Copy, Debug)]
struct Cell {
    placed: Placed,
    x: f32,
    w: f32,
    h: f32,
}
#[derive(Debug)]
pub struct Grid {
    pub columns: Vec<GridTrack>,
    pub col_gap: f32,
    pub row_gap: f32,
    scratch: Scratch,
}
#[derive(Debug, Default)]
struct Scratch {
    placed: Vec<Placed>,
    widths: Vec<f32>,
    floors: Vec<f32>,
    rows: Vec<f32>,
    cells: Vec<Cell>,
    xs: Vec<f32>,
    ys: Vec<f32>,
}
impl Default for Grid {
    fn default() -> Self {
        Self {
            columns: Vec::new(),
            col_gap: 12.,
            row_gap: 10.,
            scratch: Scratch::default(),
        }
    }
}
fn weight_or_one(w: f32) -> f32 {
    if w == 0. {
        1.
    } else {
        w
    }
}
impl Grid {
    pub fn new() -> Self {
        Self::default()
    }
    fn place(&self, cx: &Ui, id: WidgetId, out: &mut Vec<Placed>) {
        let n = self.columns.len();
        out.clear();
        if n == 0 {
            return;
        }
        let (mut row, mut col) = (0, 0);
        for &child in cx.kids(id) {
            let span = cx.core(child).map(|c| c.grid_span).unwrap_or(1).max(1) as usize;
            let span = span.min(n);
            if col + span > n {
                row += 1;
                col = 0;
            }
            out.push(Placed {
                child,
                row,
                col,
                span,
            });
            col += span;
            if col >= n {
                row += 1;
                col = 0;
            }
        }
    }
    fn content_widths(&self, cx: &mut Ui, placed: &[Placed], out: &mut Vec<f32>) {
        out.clear();
        for (i, t) in self.columns.iter().enumerate() {
            if t.kind == SizeKind::Fixed {
                out.push(t.px);
                continue;
            }
            let mut w = 0f32;
            for p in placed {
                if p.col == i && p.span == 1 {
                    w = w.max(cx.size_of(p.child).w)
                }
            }
            out.push(w);
        }
    }
    fn min_column_width(&self, cx: &mut Ui, placed: &[Placed], col: usize) -> f32 {
        let mut w = 0f32;
        for p in placed {
            if p.col != col || p.span != 1 {
                continue;
            }
            let explicit = cx.core(p.child).and_then(|c| c.width);
            let m = explicit
                .or_else(|| cx.min_content_width(p.child))
                .unwrap_or_else(|| cx.size_of(p.child).w);
            w = w.max(m);
        }
        w
    }
    fn column_widths(
        &self,
        cx: &mut Ui,
        placed: &[Placed],
        gw: f32,
        widths: &mut Vec<f32>,
        floors: &mut Vec<f32>,
    ) {
        let n = self.columns.len();
        self.content_widths(cx, placed, widths);
        let mut need = self.col_gap * n.saturating_sub(1) as f32;
        let (mut weight_sum, mut give) = (0., 0.);
        floors.clear();
        floors.resize(n, 0.);
        for (i, t) in self.columns.iter().enumerate() {
            match t.kind {
                SizeKind::Fill => {
                    weight_sum += weight_or_one(t.weight);
                    floors[i] = self.min_column_width(cx, placed, i);
                    need += floors[i];
                }
                SizeKind::Content => {
                    floors[i] = widths[i].min(self.min_column_width(cx, placed, i));
                    give += widths[i] - floors[i];
                    need += widths[i];
                }
                _ => need += widths[i],
            }
        }
        let over = need - gw;
        if over > 0. && give > 0. {
            let k = (over / give).min(1.);
            for (i, t) in self.columns.iter().enumerate() {
                if t.kind == SizeKind::Content {
                    widths[i] -= (widths[i] - floors[i]) * k;
                }
            }
        }
        let mut used = self.col_gap * n.saturating_sub(1) as f32;
        for (i, t) in self.columns.iter().enumerate() {
            if t.kind != SizeKind::Fill {
                used += widths[i];
            }
        }
        let free = (gw - used).max(0.);
        for (i, t) in self.columns.iter().enumerate() {
            if t.kind == SizeKind::Fill {
                widths[i] = free * weight_or_one(t.weight) / weight_sum;
            }
        }
    }
    fn row_heights(&self, cx: &mut Ui, placed: &[Placed], rows: &mut Vec<f32>) {
        rows.clear();
        for p in placed {
            rows.resize(rows.len().max(p.row + 1), 0.);
            rows[p.row] = rows[p.row].max(cx.size_of(p.child).h);
        }
    }
    fn cells(&self, cx: &mut Ui, gw: f32, s: &mut Scratch) {
        let Scratch {
            placed,
            widths,
            floors,
            xs,
            cells: out,
            rows,
            ..
        } = s;
        self.column_widths(cx, placed, gw, widths, floors);
        xs.clear();
        xs.resize(self.columns.len() + 1, 0.);
        for i in 0..self.columns.len() {
            xs[i + 1] = xs[i] + widths[i] + self.col_gap;
        }
        out.clear();
        rows.clear();
        for p in placed {
            let mut cell_w = -self.col_gap;
            for width in &widths[p.col..p.col + p.span] {
                cell_w += *width;
                cell_w += self.col_gap;
            }
            let align = if p.span > 1 {
                Align::Stretch
            } else {
                self.columns[p.col].align
            };
            let sz = cx.size_of(p.child);
            let w = if align == Align::Stretch {
                cell_w
            } else {
                sz.w.min(cell_w)
            };
            let x = xs[p.col]
                + match align {
                    Align::Center => (cell_w - w) / 2.,
                    Align::End => cell_w - w,
                    _ => 0.,
                };
            let h = cx.height_at(p.child, w, sz.h);
            out.push(Cell {
                placed: *p,
                x,
                w,
                h,
            });
            rows.resize(rows.len().max(p.row + 1), 0.);
            rows[p.row] = rows[p.row].max(h);
        }
    }
}
impl Widget for Grid {
    fn intrinsic_size(&mut self, cx: &mut Ui, id: WidgetId) -> Size {
        if self.columns.is_empty() || cx.kids(id).is_empty() {
            return Size::default();
        }
        let mut s = std::mem::take(&mut self.scratch);
        self.place(cx, id, &mut s.placed);
        self.content_widths(cx, &s.placed, &mut s.widths);
        self.row_heights(cx, &s.placed, &mut s.rows);
        let size = Size {
            w: s.widths.iter().sum::<f32>() + self.col_gap * (self.columns.len() - 1) as f32,
            h: s.rows.iter().sum::<f32>() + self.row_gap * s.rows.len().saturating_sub(1) as f32,
        };
        self.scratch = s;
        size
    }
    fn height_for_width(&mut self, cx: &mut Ui, id: WidgetId, w: f32) -> Option<f32> {
        if self.columns.is_empty() || cx.kids(id).is_empty() {
            return Some(0.);
        }
        let mut s = std::mem::take(&mut self.scratch);
        self.place(cx, id, &mut s.placed);
        self.cells(cx, w, &mut s);
        let h = s.rows.iter().sum::<f32>() + self.row_gap * s.rows.len().saturating_sub(1) as f32;
        self.scratch = s;
        Some(h)
    }
    fn layout_children(&mut self, cx: &mut Ui, id: WidgetId) {
        if self.columns.is_empty() || cx.kids(id).is_empty() {
            return;
        }
        let b = cx.bounds(id);
        let mut s = std::mem::take(&mut self.scratch);
        self.place(cx, id, &mut s.placed);
        self.cells(cx, b.w, &mut s);
        let Scratch {
            cells, rows, ys, ..
        } = &mut s;
        ys.clear();
        ys.resize(rows.len() + 1, 0.);
        for i in 0..rows.len() {
            ys[i + 1] = ys[i] + rows[i] + self.row_gap;
        }
        for c in cells.iter() {
            let row = c.placed.row;
            cx.set_bounds(
                c.placed.child,
                r(b.x + c.x, b.y + ys[row] + (rows[row] - c.h) / 2., c.w, c.h),
            );
            cx.layout_subtree(c.placed.child);
        }
        self.scratch = s;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::richtext::{RichText, Span};
    use crate::widget::{Core, Plain};
    use crate::widgets::Label;
    fn scene() -> (Ui, WidgetId) {
        let mut cx = Ui::new();
        let id = cx.create(Plain);
        cx.core_mut(id).unwrap().bounds = r(10., 20., 300., 200.);
        (cx, id)
    }
    fn child(cx: &mut Ui, parent: WidgetId, w: f32, h: f32, span: i32) -> WidgetId {
        let id = cx.create_with(
            Plain,
            Core {
                width: Some(w),
                height: Some(h),
                grid_span: span,
                ..Default::default()
            },
        );
        cx.add(parent, id);
        id
    }
    #[test]
    fn empty_and_span_placement() {
        let (mut cx, id) = scene();
        let mut grid = Grid::new();
        assert_eq!(grid.intrinsic_size(&mut cx, id), Size::default());
        assert_eq!(grid.height_for_width(&mut cx, id, 20.), Some(0.));
        grid.columns = vec![GridTrack::default(); 3];
        child(&mut cx, id, 10., 10., 2);
        child(&mut cx, id, 10., 10., 2);
        child(&mut cx, id, 10., 10., 99);
        child(&mut cx, id, 10., 10., 0);
        let mut placed = Vec::new();
        grid.place(&cx, id, &mut placed);
        assert_eq!(
            placed
                .iter()
                .map(|p| (p.row, p.col, p.span))
                .collect::<Vec<_>>(),
            [(0, 0, 2), (1, 0, 2), (2, 0, 3), (3, 0, 1)]
        );
    }
    #[test]
    fn fixed_content_and_weighted_fill() {
        let (mut cx, id) = scene();
        let grid = Grid {
            columns: vec![
                GridTrack {
                    kind: SizeKind::Fixed,
                    px: 50.,
                    ..Default::default()
                },
                GridTrack {
                    kind: SizeKind::Fill,
                    ..Default::default()
                },
                GridTrack {
                    kind: SizeKind::Fill,
                    weight: 2.,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        for _ in 0..3 {
            child(&mut cx, id, 10., 20., 1);
        }
        let mut p = Vec::new();
        grid.place(&cx, id, &mut p);
        let mut widths = Vec::new();
        grid.column_widths(&mut cx, &p, 300., &mut widths, &mut Vec::new());
        assert_eq!(widths, [50., 226. / 3., 452. / 3.]);
    }
    #[test]
    fn alignment_span_and_vertical_center() {
        let (mut cx, id) = scene();
        let mut grid = Grid {
            columns: vec![
                GridTrack {
                    kind: SizeKind::Fixed,
                    px: 100.,
                    align: Align::End,
                    ..Default::default()
                },
                GridTrack {
                    kind: SizeKind::Fill,
                    align: Align::Center,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let a = child(&mut cx, id, 40., 10., 1);
        let b = child(&mut cx, id, 20., 30., 1);
        let wide = child(&mut cx, id, 5., 15., 2);
        grid.layout_children(&mut cx, id);
        assert_eq!(cx.bounds(a), r(70., 30., 40., 10.));
        assert_eq!(cx.bounds(b), r(206., 20., 20., 30.));
        assert_eq!(cx.bounds(wide), r(10., 60., 300., 15.));
        assert_eq!(grid.intrinsic_size(&mut cx, id), Size::new(132., 55.));
        assert_eq!(grid.height_for_width(&mut cx, id, 300.), Some(55.));
    }
    fn wrapping_label(cx: &mut Ui, parent: WidgetId, text: &str) -> WidgetId {
        let mut l = Label::new(text, caution_gfx::Font::default(), None);
        l.wrap = true;
        let id = cx.create(l);
        cx.add(parent, id);
        id
    }
    #[test]
    fn wrapped_content_yields_to_fill_minimum() {
        // fake_ui: 7px per rune. Caption natural 98px, widest word 70px;
        // control floor is its widest word, 28px.
        let mut cx = crate::testutil::fake_ui();
        let id = cx.create(Plain);
        let mut grid = Grid {
            columns: vec![
                GridTrack::default(),
                GridTrack {
                    kind: SizeKind::Fill,
                    align: Align::Stretch,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let caption = wrapping_label(&mut cx, id, "abcdefghij klm");
        wrapping_label(&mut cx, id, "abcd efgh");
        assert_eq!(cx.min_content_width(caption), Some(70.));
        let mut p = Vec::new();
        grid.place(&cx, id, &mut p);
        let (mut widths, mut floors) = (Vec::new(), Vec::new());
        grid.column_widths(&mut cx, &p, 150., &mut widths, &mut floors);
        assert_eq!(widths, [98., 40.]);
        assert_eq!(floors, [70., 28.]);
        // over 18 of 28 giveable: the caption gives up 18px, fill keeps its floor
        grid.column_widths(&mut cx, &p, 120., &mut widths, &mut floors);
        assert_eq!(widths, [80., 28.]);
        // past the floors the caption stops at its widest word
        grid.column_widths(&mut cx, &p, 80., &mut widths, &mut floors);
        assert_eq!(widths, [70., 0.]);
        // no MinContentWidth capability: explicit width, else natural width
        let plain = child(&mut cx, id, 33., 10., 1);
        assert_eq!(cx.min_content_width(plain), None);
        assert_eq!(grid.height_for_width(&mut cx, id, 150.).map(|h| h > 0.), Some(true));
    }
    #[test]
    fn wrapped_richtext_shrinks_to_widest_word() {
        // rich_ui: 7px proportional, 10px mono.
        // "hi " (21) + mono "code" (40) + " tail" (35) => natural 96px, widest word "code" = 40px.
        let mut cx = crate::testutil::rich_ui();
        let id = cx.create(Plain);
        let grid = Grid {
            columns: vec![
                GridTrack::default(),
                GridTrack {
                    kind: SizeKind::Fill,
                    align: Align::Stretch,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let rt = RichText::new(caution_gfx::Font::default(), None).with_spans(vec![
            Span { text: "hi ".into(), ..Default::default() },
            Span { text: "code".into(), mono: true, ..Default::default() },
            Span { text: " tail".into(), ..Default::default() },
        ]);
        let rt_id = cx.create(rt);
        cx.add(id, rt_id);
        child(&mut cx, id, 60., 20., 1);
        assert_eq!(cx.min_content_width(rt_id), Some(40.));

        let mut p = Vec::new();
        grid.place(&cx, id, &mut p);
        let (mut widths, mut floors) = (Vec::new(), Vec::new());
        // Tight grid: col_gap=12, fill floor=60, content natural=96, content floor=40.
        // need = 12 + 96 + 60 = 168. At gw = 112 (exact floors + gap), content shrinks to 40, fill gets 60.
        grid.column_widths(&mut cx, &p, 112., &mut widths, &mut floors);
        assert_eq!(floors, [40., 60.]);
        assert_eq!(widths, [40., 60.]);

        // Single-line RichText does not shrink (min_content_width returns None).
        let mut single = RichText::new(caution_gfx::Font::default(), None).with_spans(vec![
            Span { text: "hi code tail".into(), ..Default::default() },
        ]);
        single.single_line = true;
        let single_id = cx.create(single);
        assert_eq!(cx.min_content_width(single_id), None);
    }
    #[test]
    fn layout_reuses_scratch_buffers() {
        let (mut cx, id) = scene();
        let mut grid = Grid {
            columns: vec![GridTrack::default(); 2],
            ..Default::default()
        };
        for _ in 0..12 {
            child(&mut cx, id, 20., 10., 1);
        }
        grid.layout_children(&mut cx, id);
        let capacities = |g: &Grid| {
            let s = &g.scratch;
            [
                s.placed.capacity(),
                s.widths.capacity(),
                s.floors.capacity(),
                s.rows.capacity(),
                s.cells.capacity(),
                s.xs.capacity(),
                s.ys.capacity(),
            ]
        };
        let before = capacities(&grid);
        let ptr = grid.scratch.cells.as_ptr();
        grid.layout_children(&mut cx, id);
        assert_eq!(before, capacities(&grid));
        assert_eq!(ptr, grid.scratch.cells.as_ptr());
    }
}
