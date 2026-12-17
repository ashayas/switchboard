//! Draggable two-pane splitter, ported from terminal/ui/splitview.go.
use crate::containers::Axis;
use crate::theme::{self, T};
use crate::ui::Ui;
use crate::widget::{contains, Widget, WidgetId};
use caution_gfx::{self as gfx, DisplayList, Rect};
use std::rc::Rc;
pub const SPLIT_DIVIDER: f32 = 6.;
pub const SPLIT_SLOP: f32 = 3.;
pub type ResizeCallback = Rc<dyn Fn(&mut Ui, f32)>;
pub struct SplitView {
    pub axis: Axis,
    pub pos: f32,
    pub pin_end: bool,
    pub min_a: f32,
    pub min_b: f32,
    pub on_resize: Option<ResizeCallback>,
    first: f32,
    hover_divider: bool,
    grab: Option<f32>,
}
impl Default for SplitView {
    fn default() -> Self {
        Self {
            axis: Axis::H,
            pos: 300.,
            pin_end: false,
            min_a: 80.,
            min_b: 80.,
            on_resize: None,
            first: 0.,
            hover_divider: false,
            grab: None,
        }
    }
}
impl SplitView {
    pub fn new() -> Self {
        Self::default()
    }
    fn main_size(&self, b: Rect) -> f32 {
        if self.axis == Axis::V {
            b.h
        } else {
            b.w
        }
    }
    fn set_first(&mut self, b: Rect, a: f32) {
        let main = self.main_size(b);
        self.first = a
            .max(self.min_a)
            .min(self.min_a.max(main - SPLIT_DIVIDER - self.min_b));
        self.pos = if self.pin_end {
            main - SPLIT_DIVIDER - self.first
        } else {
            self.first
        };
    }
    fn split(&self, cx: &Ui, id: WidgetId) -> bool {
        cx.kids(id).len() > 1
    }
    fn divider_rect(&self, b: Rect) -> Rect {
        if self.axis == Axis::H {
            gfx::r(
                b.x + self.first - SPLIT_SLOP,
                b.y,
                SPLIT_DIVIDER + 2. * SPLIT_SLOP,
                b.h,
            )
        } else {
            gfx::r(
                b.x,
                b.y + self.first - SPLIT_SLOP,
                b.w,
                SPLIT_DIVIDER + 2. * SPLIT_SLOP,
            )
        }
    }
}
impl Widget for SplitView {
    fn interactive(&self, _: &Ui, _: WidgetId) -> bool {
        true
    }
    fn layout_children(&mut self, cx: &mut Ui, id: WidgetId) {
        let b = cx.bounds(id);
        let n = cx.kids(id).len();
        if n < 2 {
            if let Some(child) = cx.kid(id, 0) {
                cx.set_bounds(child, b);
                cx.layout_subtree(child);
            }
            return;
        }
        let a = if self.pin_end {
            self.main_size(b) - SPLIT_DIVIDER - self.pos
        } else {
            self.pos
        };
        self.set_first(b, a);
        let first = cx.kid(id, 0).unwrap();
        let second = cx.kid(id, 1).unwrap();
        let start = self.first + SPLIT_DIVIDER;
        let (a, b2) = if self.axis == Axis::H {
            (
                gfx::r(b.x, b.y, self.first, b.h),
                gfx::r(b.x + start, b.y, (b.w - start).max(0.), b.h),
            )
        } else {
            (
                gfx::r(b.x, b.y, b.w, self.first),
                gfx::r(b.x, b.y + start, b.w, (b.h - start).max(0.)),
            )
        };
        cx.set_bounds(first, a);
        cx.layout_subtree(first);
        cx.set_bounds(second, b2);
        cx.layout_subtree(second);
        for i in 2..n {
            let child = cx.kid(id, i).unwrap();
            cx.set_bounds(child, Rect::default());
        }
    }
    fn paint_overlay(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        if !self.split(cx, id) || (!self.hover_divider && self.grab.is_none()) {
            return;
        }
        let b = cx.bounds(id);
        let c = self.first + SPLIT_DIVIDER / 2.;
        let line = if self.axis == Axis::H {
            gfx::r(b.x + c - 1.5, b.y, 3., b.h)
        } else {
            gfx::r(b.x, b.y + c - 1.5, b.w, 3.)
        };
        dl.fill(
            line,
            gfx::with_alpha(theme::color(T::Accent), 0.7),
            gfx::corner_radius(1.5),
        );
    }
    fn hit_test(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) -> Option<WidgetId> {
        let b = cx.bounds(id);
        if !contains(b, x, y) {
            return None;
        }
        if self.split(cx, id) && contains(self.divider_rect(b), x, y) {
            return Some(id);
        }
        for i in (0..cx.kids(id).len()).rev() {
            let child = cx.kid(id, i).unwrap();
            if let Some(hit) = cx.hit_test(child, x, y) {
                return Some(hit);
            }
        }
        None
    }
    fn cursor(&self, _: &Ui, _: WidgetId) -> &'static str {
        if self.axis == Axis::H {
            "col-resize"
        } else {
            "row-resize"
        }
    }
    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32, _: i32) {
        let v = if self.axis == Axis::V { y } else { x };
        self.grab = Some(v - self.first);
        cx.invalidate_widget(id);
    }
    fn on_pointer_drag(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        let Some(grab) = self.grab else { return };
        let v = if self.axis == Axis::V { y } else { x };
        self.set_first(cx.bounds(id), v - grab);
        cx.invalidate_widget(id);
    }
    fn on_pointer_up(&mut self, cx: &mut Ui, id: WidgetId, _: f32, _: f32) {
        if self.grab.take().is_none() {
            return;
        }
        cx.invalidate_widget(id);
        if let Some(f) = self.on_resize.clone() {
            f(cx, (self.pos + 0.5) as i32 as f32);
        }
    }
    fn on_hover_change(&mut self, cx: &mut Ui, id: WidgetId, h: bool) {
        self.hover_divider = h;
        cx.invalidate_widget(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widget::Plain;
    use std::cell::Cell;
    fn scene() -> (Ui, WidgetId, WidgetId, WidgetId) {
        let mut cx = Ui::new();
        let id = cx.create(Plain);
        let a = cx.create(Plain);
        let b = cx.create(Plain);
        cx.add(id, a);
        cx.add(id, b);
        cx.core_mut(id).unwrap().bounds = gfx::r(0., 0., 600., 400.);
        (cx, id, a, b)
    }
    #[test]
    fn one_pane_has_no_divider() {
        let (mut cx, id, a, b) = scene();
        cx.detach(b);
        let mut sp = SplitView::new();
        sp.layout_children(&mut cx, id);
        assert_eq!(cx.bounds(a), gfx::r(0., 0., 600., 400.));
        assert_ne!(sp.hit_test(&mut cx, id, 300., 10.), Some(id));
    }
    #[test]
    fn pin_end_resize_and_drag() {
        let (mut cx, id, a, b) = scene();
        let mut sp = SplitView {
            pin_end: true,
            pos: 200.,
            min_a: 100.,
            min_b: 100.,
            ..Default::default()
        };
        sp.layout_children(&mut cx, id);
        assert_eq!(cx.bounds(a), gfx::r(0., 0., 394., 400.));
        assert_eq!(cx.bounds(b), gfx::r(400., 0., 200., 400.));
        cx.core_mut(id).unwrap().bounds.w = 900.;
        sp.layout_children(&mut cx, id);
        assert_eq!(cx.bounds(b), gfx::r(700., 0., 200., 400.));
        cx.core_mut(id).unwrap().bounds.w = 600.;
        sp.layout_children(&mut cx, id);
        let output = Rc::new(Cell::new(0.));
        let cb = output.clone();
        sp.on_resize = Some(Rc::new(move |_, pos| cb.set(pos)));
        sp.on_pointer_down(&mut cx, id, 397., 10., 0);
        sp.on_pointer_drag(&mut cx, id, 297., 10.);
        sp.on_pointer_up(&mut cx, id, 297., 10.);
        sp.layout_children(&mut cx, id);
        assert_eq!(cx.bounds(b), gfx::r(300., 0., 300., 400.));
        assert_eq!(sp.pos, 300.);
        assert_eq!(output.get(), 300.);
    }
    #[test]
    fn vertical_minimums_extra_children_and_hover() {
        let (mut cx, id, a, b) = scene();
        let extra = cx.create(Plain);
        cx.add(id, extra);
        let mut sp = SplitView {
            axis: Axis::V,
            pos: 999.,
            ..Default::default()
        };
        sp.layout_children(&mut cx, id);
        assert_eq!(cx.bounds(a), gfx::r(0., 0., 600., 314.));
        assert_eq!(cx.bounds(b), gfx::r(0., 320., 600., 80.));
        assert_eq!(cx.bounds(extra), Rect::default());
        assert_eq!(sp.cursor(&cx, id), "row-resize");
        assert_eq!(sp.hit_test(&mut cx, id, 10., 315.), Some(id));
        let mut dl = DisplayList::new();
        sp.paint_overlay(&mut cx, id, &mut dl);
        assert!(dl.cmds.is_empty());
        sp.on_hover_change(&mut cx, id, true);
        sp.paint_overlay(&mut cx, id, &mut dl);
        assert_eq!(dl.cmds[0].rect, gfx::r(0., 315.5, 600., 3.));
    }
    #[test]
    fn mounted_drag_through_ui_dispatch() {
        let mut cx = crate::testutil::fake_ui();
        let id = cx.create(SplitView::new());
        let (a, b) = (cx.create(Plain), cx.create(Plain));
        cx.add(id, a);
        cx.add(id, b);
        crate::testutil::mount(&mut cx, id);
        crate::testutil::frame(&mut cx);
        assert_eq!(cx.bounds(a), gfx::r(0., 0., 300., 600.));
        assert_eq!(cx.bounds(b), gfx::r(306., 0., 494., 600.));
        assert_eq!(cx.hit_test(id, 303., 50.), Some(id));
        let pos = Rc::new(Cell::new(0.));
        let out = pos.clone();
        cx.with::<SplitView, _>(id, |s, _| s.on_resize = Some(Rc::new(move |_, p| out.set(p))));
        crate::testutil::drag(&mut cx, (303., 50.), (403.4, 50.));
        crate::testutil::frame(&mut cx);
        assert_eq!(pos.get(), 400.);
        assert_eq!(cx.bounds(a), gfx::r(0., 0., 400.4, 600.));
        assert_eq!(cx.downcast::<SplitView>(id).unwrap().pos, 400.4);
    }
}
