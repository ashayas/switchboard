//! Port of terminal/ui/containers.go: Dock, Stack (H/V), Flow, Scroller and
//! ScrollView.

use caution_gfx::{self as gfx, DisplayList, Rect};

use crate::theme::{self, T};
use crate::ui::Ui;
use crate::widget::{contains, DockSide, Size, SizeKind, Widget, WidgetId};

// ---------------------------------------------------------------------------
// Dock

#[derive(Default)]
pub struct Dock {
    pub padding: f32,
    pub gap: f32,
}

impl Dock {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Widget for Dock {
    fn may_wrap(&self) -> bool {
        false
    }
    fn has_paint_overlay(&self) -> bool {
        false
    }

    fn layout_children(&mut self, cx: &mut Ui, id: WidgetId) {
        let mut rem = gfx::inset(cx.bounds(id), self.padding);
        let n = cx.kid_count(id);
        for i in 0..n {
            let Some(c) = cx.kid(id, i) else { continue };
            let sz = cx.size_of(c);
            let dock = cx.core(c).map(|k| k.dock).unwrap_or_default();
            let b = match dock {
                DockSide::Top => {
                    let h = cx.height_at(c, rem.w, sz.h).min(rem.h);
                    let b = gfx::r(rem.x, rem.y, rem.w, h);
                    rem.y += h + self.gap;
                    rem.h = (rem.h - h - self.gap).max(0.0);
                    b
                }
                DockSide::Bottom => {
                    let h = cx.height_at(c, rem.w, sz.h).min(rem.h);
                    let b = gfx::r(rem.x, rem.y + rem.h - h, rem.w, h);
                    rem.h = (rem.h - h - self.gap).max(0.0);
                    b
                }
                DockSide::Left => {
                    let w = sz.w.min(rem.w);
                    let b = gfx::r(rem.x, rem.y, w, rem.h);
                    rem.x += w + self.gap;
                    rem.w = (rem.w - w - self.gap).max(0.0);
                    b
                }
                DockSide::Right => {
                    let w = sz.w.min(rem.w);
                    let b = gfx::r(rem.x + rem.w - w, rem.y, w, rem.h);
                    rem.w = (rem.w - w - self.gap).max(0.0);
                    b
                }
                DockSide::Fill => rem,
            };
            cx.set_bounds(c, b);
            cx.layout_subtree(c);
        }
    }
}

// ---------------------------------------------------------------------------
// Stack

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
    Stretch,
}

impl Align {
    pub fn parse(s: &str) -> Self {
        match s {
            "center" => Align::Center,
            "end" => Align::End,
            "stretch" => Align::Stretch,
            _ => Align::Start,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Axis {
    #[default]
    H,
    V,
}

impl Axis {
    pub fn parse(s: &str) -> Self {
        if s == "v" {
            Axis::V
        } else {
            Axis::H
        }
    }
}

pub struct Stack {
    pub axis: Axis,
    pub padding: f32,
    pub spacing: f32,
    pub align: Align,
    mains: Vec<f32>,
    crosses: Vec<f32>,
}

impl Stack {
    pub fn new(axis: Axis) -> Self {
        Stack { axis, padding: 0.0, spacing: 8.0, align: Align::Start, mains: Vec::new(), crosses: Vec::new() }
    }
    pub fn hstack() -> Self {
        Self::new(Axis::H)
    }
    pub fn vstack() -> Self {
        Self::new(Axis::V)
    }

    /// Go `mainSizes`, written into `out` (reused buffer). Also caches the
    /// child's natural cross size in `crosses` (NaN when not yet computed).
    fn main_sizes(&self, cx: &mut Ui, id: WidgetId, main_avail: f32, cross_avail: f32, out: &mut Vec<f32>, crosses: &mut Vec<f32>) {
        let n = cx.kid_count(id);
        let mut used = self.spacing * (n.max(1) - 1) as f32;
        let mut weight_sum = 0.0;
        out.clear();
        out.resize(n, 0.0);
        crosses.clear();
        crosses.resize(n, f32::NAN);
        for i in 0..n {
            let Some(c) = cx.kid(id, i) else { continue };
            let ss = cx.core(c).map(|k| k.stack_size).unwrap_or_default();
            if ss.kind == SizeKind::Fill {
                weight_sum += ss.weight;
                continue;
            }
            if ss.kind == SizeKind::Fixed {
                out[i] = ss.px;
                used += ss.px;
                continue;
            }
            let sz = cx.size_of(c);
            let m = if self.axis == Axis::V {
                crosses[i] = sz.w;
                let cw = if self.align == Align::Stretch { cross_avail } else { sz.w.min(cross_avail) };
                cx.height_at(c, cw, sz.h)
            } else {
                crosses[i] = sz.h;
                sz.w
            };
            out[i] = m;
            used += m;
        }
        if weight_sum > 0.0 {
            let leftover = (main_avail - used).max(0.0);
            for (i, slot) in out.iter_mut().enumerate().take(n) {
                let Some(c) = cx.kid(id, i) else { continue };
                let ss = cx.core(c).map(|k| k.stack_size).unwrap_or_default();
                if ss.kind == SizeKind::Fill {
                    *slot = leftover * ss.weight / weight_sum;
                }
            }
        }
    }
}

impl Widget for Stack {
    fn has_paint_overlay(&self) -> bool {
        false
    }

    fn intrinsic_size(&mut self, cx: &mut Ui, id: WidgetId) -> Size {
        let n = cx.kid_count(id);
        let mut main = self.spacing * (n.max(1) - 1) as f32;
        let mut cross: f32 = 0.0;
        for i in 0..n {
            let Some(c) = cx.kid(id, i) else { continue };
            let sz = cx.size_of(c);
            let ss = cx.core(c).map(|k| k.stack_size).unwrap_or_default();
            if ss.kind == SizeKind::Fixed {
                main += ss.px;
            } else if self.axis == Axis::H {
                main += sz.w;
            } else {
                main += sz.h;
            }
            cross = if self.axis == Axis::H { cross.max(sz.h) } else { cross.max(sz.w) };
        }
        let pad = self.padding * 2.0;
        if self.axis == Axis::H {
            Size::new(main + pad, cross + pad)
        } else {
            Size::new(cross + pad, main + pad)
        }
    }

    fn height_for_width(&mut self, cx: &mut Ui, id: WidgetId, w: f32) -> Option<f32> {
        let inner = (w - self.padding * 2.0).max(0.0);
        let n = cx.kid_count(id);
        let mut h: f32 = 0.0;
        if self.axis == Axis::V {
            h = self.spacing * (n.max(1) - 1) as f32;
            for i in 0..n {
                let Some(c) = cx.kid(id, i) else { continue };
                let ss = cx.core(c).map(|k| k.stack_size).unwrap_or_default();
                if ss.kind == SizeKind::Fixed {
                    h += ss.px;
                    continue;
                }
                let sz = cx.size_of(c);
                let cw = if self.align == Align::Stretch { inner } else { sz.w.min(inner) };
                h += cx.height_at(c, cw, sz.h);
            }
        } else {
            let mut mains = std::mem::take(&mut self.mains);
            let mut crosses = std::mem::take(&mut self.crosses);
            self.main_sizes(cx, id, inner, 0.0, &mut mains, &mut crosses);
            for i in 0..n {
                let Some(c) = cx.kid(id, i) else { continue };
                let fb = if crosses[i].is_nan() { cx.size_of(c).h } else { crosses[i] };
                h = h.max(cx.height_at(c, mains[i], fb));
            }
            self.mains = mains;
            self.crosses = crosses;
        }
        Some(h + self.padding * 2.0)
    }

    fn layout_children(&mut self, cx: &mut Ui, id: WidgetId) {
        let n = cx.kid_count(id);
        if n == 0 {
            return;
        }
        let r = gfx::inset(cx.bounds(id), self.padding);
        let (main_avail, cross_avail) = if self.axis == Axis::V { (r.h, r.w) } else { (r.w, r.h) };
        let mut mains = std::mem::take(&mut self.mains);
        let mut crosses = std::mem::take(&mut self.crosses);
        self.main_sizes(cx, id, main_avail, cross_avail, &mut mains, &mut crosses);
        let mut pos = if self.axis == Axis::V { r.y } else { r.x };
        for i in 0..n {
            let main = mains[i];
            let Some(c) = cx.kid(id, i) else { continue };
            let cross = if self.align == Align::Stretch {
                cross_avail
            } else {
                let cross_nat = if self.axis == Axis::H {
                    let fb = if crosses[i].is_nan() { cx.size_of(c).h } else { crosses[i] };
                    cx.height_at(c, main, fb)
                } else if crosses[i].is_nan() {
                    cx.size_of(c).w
                } else {
                    crosses[i]
                };
                cross_nat.min(cross_avail)
            };
            let mut cross_pos = if self.axis == Axis::V { r.x } else { r.y };
            match self.align {
                Align::Center => cross_pos += (cross_avail - cross) / 2.0,
                Align::End => cross_pos += cross_avail - cross,
                _ => {}
            }
            let b = if self.axis == Axis::H {
                gfx::r(pos, cross_pos, main, cross)
            } else {
                gfx::r(cross_pos, pos, cross, main)
            };
            cx.set_bounds(c, b);
            pos += main + self.spacing;
            cx.layout_subtree(c);
        }
        self.mains = mains;
        self.crosses = crosses;
    }
}

// ---------------------------------------------------------------------------
// Flow

pub struct Flow {
    pub padding: f32,
    pub gap: f32,
    pub row_gap: Option<f32>,
    pub align: Align,
    rows: Vec<FlowRow>,
    ws: Vec<f32>,
}

#[derive(Clone, Copy, Default)]
struct FlowRow {
    start: usize,
    end: usize,
    h: f32,
}

impl Default for Flow {
    fn default() -> Self {
        Self::new()
    }
}

impl Flow {
    pub fn new() -> Self {
        Flow { padding: 0.0, gap: 8.0, row_gap: None, align: Align::Start, rows: Vec::new(), ws: Vec::new() }
    }

    fn row_gap(&self) -> f32 {
        self.row_gap.unwrap_or(self.gap)
    }

    fn compute_rows(&mut self, cx: &mut Ui, id: WidgetId, avail: f32) {
        self.rows.clear();
        self.ws.clear();
        let n = cx.kid_count(id);
        let mut x: f32 = 0.0;
        for i in 0..n {
            let Some(c) = cx.kid(id, i) else {
                self.ws.push(0.0);
                continue;
            };
            let sz = cx.size_of(c);
            let w = sz.w.min(avail);
            self.ws.push(w);
            if self.rows.is_empty() || x > 0.0 && x + self.gap + w > avail {
                self.rows.push(FlowRow { start: i, end: i, h: 0.0 });
                x = w;
            } else {
                x += self.gap + w;
            }
            let h = cx.height_at(c, w, sz.h);
            let r = self.rows.last_mut().unwrap();
            r.end = i + 1;
            r.h = r.h.max(h);
        }
    }
}

impl Widget for Flow {
    fn intrinsic_size(&mut self, cx: &mut Ui, id: WidgetId) -> Size {
        let n = cx.kid_count(id);
        let mut w = self.gap * (n.max(1) - 1) as f32;
        let mut h: f32 = 0.0;
        for i in 0..n {
            let Some(c) = cx.kid(id, i) else { continue };
            let sz = cx.size_of(c);
            w += sz.w;
            h = h.max(sz.h);
        }
        Size::new(w + self.padding * 2.0, h + self.padding * 2.0)
    }

    fn height_for_width(&mut self, cx: &mut Ui, id: WidgetId, w: f32) -> Option<f32> {
        self.compute_rows(cx, id, (w - self.padding * 2.0).max(0.0));
        let mut h = self.row_gap() * (self.rows.len().max(1) - 1) as f32;
        for r in &self.rows {
            h += r.h;
        }
        Some(h + self.padding * 2.0)
    }

    fn layout_children(&mut self, cx: &mut Ui, id: WidgetId) {
        let r = gfx::inset(cx.bounds(id), self.padding);
        self.compute_rows(cx, id, r.w);
        let mut y = r.y;
        let rg = self.row_gap();
        for ri in 0..self.rows.len() {
            let row = self.rows[ri];
            let mut x = r.x;
            for i in row.start..row.end {
                let Some(c) = cx.kid(id, i) else { continue };
                let w = self.ws[i];
                let fb = cx.size_of(c).h;
                let mut h = cx.height_at(c, w, fb);
                let mut top = y;
                match self.align {
                    Align::Center => top += (row.h - h) / 2.0,
                    Align::End => top += row.h - h,
                    Align::Stretch => h = row.h,
                    Align::Start => {}
                }
                cx.set_bounds(c, gfx::r(x, top, w, h));
                x += w + self.gap;
                cx.layout_subtree(c);
            }
            y += row.h + rg;
        }
    }
}

// ---------------------------------------------------------------------------
// Scroller (embedded by ScrollView and TableView)

pub const SCROLL_GUTTER: f32 = 10.0;

/// Scroll state + thumbs. Methods take the owning node's bounds (or `cx`/`id`
/// when they invalidate). `viewport_fn` maps bounds → viewport (TableView
/// subtracts its header); None = bounds.
#[derive(Default)]
pub struct Scroller {
    pub scroll_y: f32,
    pub scroll_x: f32,
    pub content_h: f32,
    pub content_w: f32,
    pub drag_grab: Option<f32>,
    pub drag_grab_x: Option<f32>,
    pub viewport_fn: Option<fn(Rect) -> Rect>,
}

impl Scroller {
    pub fn viewport(&self, bounds: Rect) -> Rect {
        match self.viewport_fn {
            Some(f) => f(bounds),
            None => bounds,
        }
    }
    pub fn max_scroll(&self, bounds: Rect) -> f32 {
        (self.content_h - self.viewport(bounds).h).max(0.0)
    }
    pub fn max_scroll_x(&self, bounds: Rect) -> f32 {
        (self.content_w - self.viewport(bounds).w).max(0.0)
    }
    pub fn scrollable(&self, bounds: Rect) -> bool {
        self.max_scroll(bounds) > 0.5
    }
    pub fn scrollable_x(&self, bounds: Rect) -> bool {
        self.max_scroll_x(bounds) > 0.5
    }
    pub fn clamp_scroll(&mut self, bounds: Rect) {
        self.scroll_y = self.scroll_y.max(0.0).min(self.max_scroll(bounds));
        self.scroll_x = self.scroll_x.max(0.0).min(self.max_scroll_x(bounds));
    }
    pub fn scroll_by(&mut self, cx: &mut Ui, id: WidgetId, dy: f32) {
        let b = cx.bounds(id);
        let next = (self.scroll_y + dy).max(0.0).min(self.max_scroll(b));
        if next != self.scroll_y {
            self.scroll_y = next;
            cx.invalidate_widget(id);
        }
    }
    pub fn scroll_by_x(&mut self, cx: &mut Ui, id: WidgetId, dx: f32) {
        let b = cx.bounds(id);
        let next = (self.scroll_x + dx).max(0.0).min(self.max_scroll_x(b));
        if next != self.scroll_x {
            self.scroll_x = next;
            cx.invalidate_widget(id);
        }
    }
    pub fn thumb_rect(&self, bounds: Rect) -> Option<Rect> {
        if !self.scrollable(bounds) {
            return None;
        }
        let v = self.viewport(bounds);
        let track = v.h - 8.0;
        let h = (track * (v.h / self.content_h)).max(28.0);
        let y = v.y + 4.0 + (self.scroll_y / self.max_scroll(bounds)) * (track - h);
        Some(gfx::r(v.x + v.w - SCROLL_GUTTER, y, 6.0, h))
    }
    pub fn h_thumb_rect(&self, bounds: Rect) -> Option<Rect> {
        if !self.scrollable_x(bounds) {
            return None;
        }
        let v = self.viewport(bounds);
        let track = v.w - 8.0;
        let w = (track * (v.w / self.content_w)).max(28.0);
        let x = v.x + 4.0 + (self.scroll_x / self.max_scroll_x(bounds)) * (track - w);
        Some(gfx::r(x, v.y + v.h - 10.0, w, 6.0))
    }
    pub fn paint_thumbs(&self, dl: &mut DisplayList, bounds: Rect) {
        let ink = theme::color(T::Ink);
        if let Some(t) = self.thumb_rect(bounds) {
            let a = if self.drag_grab.is_some() { 0.5 } else { 0.25 };
            dl.fill(t, gfx::with_alpha(ink, a), gfx::corner_radius(3.0));
        }
        if let Some(t) = self.h_thumb_rect(bounds) {
            let a = if self.drag_grab_x.is_some() { 0.5 } else { 0.25 };
            dl.fill(t, gfx::with_alpha(ink, a), gfx::corner_radius(3.0));
        }
    }
    pub fn thumb_down(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) -> bool {
        let b = cx.bounds(id);
        if let Some(t) = self.thumb_rect(b).filter(|t| contains(*t, x, y)) {
            self.drag_grab = Some(y - t.y);
            cx.invalidate_widget(id);
            return true;
        }
        if let Some(t) = self.h_thumb_rect(b).filter(|t| contains(*t, x, y)) {
            self.drag_grab_x = Some(x - t.x);
            cx.invalidate_widget(id);
            return true;
        }
        false
    }
    pub fn thumb_drag(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) -> bool {
        let b = cx.bounds(id);
        if let Some(grab) = self.drag_grab {
            let v = self.viewport(b);
            let track = v.h - 8.0;
            let h = (track * (v.h / self.content_h)).max(28.0);
            let rng = track - h;
            if rng > 0.0 {
                let ratio = (y - grab - (v.y + 4.0)) / rng;
                let m = self.max_scroll(b);
                let next = (ratio * m).max(0.0).min(m);
                if next != self.scroll_y {
                    self.scroll_y = next;
                    cx.invalidate_widget(id);
                }
            }
            return true;
        }
        if let Some(grab) = self.drag_grab_x {
            let v = self.viewport(b);
            let track = v.w - 8.0;
            let w = (track * (v.w / self.content_w)).max(28.0);
            let rng = track - w;
            if rng > 0.0 {
                let ratio = (x - grab - (v.x + 4.0)) / rng;
                let m = self.max_scroll_x(b);
                let next = (ratio * m).max(0.0).min(m);
                if next != self.scroll_x {
                    self.scroll_x = next;
                    cx.invalidate_widget(id);
                }
            }
            return true;
        }
        false
    }
    pub fn thumb_up(&mut self, cx: &mut Ui, id: WidgetId) {
        if self.drag_grab.is_some() || self.drag_grab_x.is_some() {
            self.drag_grab = None;
            self.drag_grab_x = None;
            cx.invalidate_widget(id);
        }
    }
}

// ---------------------------------------------------------------------------
// ScrollView

#[derive(Default)]
pub struct ScrollView {
    pub scroller: Scroller,
    pub content_inset_bottom: f32,
    pub stick_bottom: bool,
    last_max: f32,
    gutter: bool,
}

impl ScrollView {
    pub fn new() -> Self {
        Self::default()
    }

    /// Core for a new ScrollView (Go NewScrollView sets Clips).
    pub fn core() -> crate::widget::Core {
        crate::widget::Core { clips: true, ..Default::default() }
    }

    /// Create a ScrollView node (clipping on).
    pub fn create(cx: &mut Ui) -> WidgetId {
        cx.create_with(ScrollView::new(), ScrollView::core())
    }

    fn content_width(&self, bounds: Rect) -> f32 {
        if self.gutter {
            (bounds.w - SCROLL_GUTTER).max(0.0)
        } else {
            bounds.w
        }
    }

    fn extent(&self, cx: &mut Ui, id: WidgetId, width: f32) -> (f32, f32) {
        let (mut extent, mut extent_w) = (0.0f32, 0.0f32);
        let n = cx.kid_count(id);
        for i in 0..n {
            let Some(c) = cx.kid(id, i) else { continue };
            let Some(cb) = cx.core(c) else { continue };
            let (frame, anchors, ew, eh) = (cb.frame, cb.anchors, cb.width, cb.height);
            if let Some(f) = frame {
                extent = extent.max(f.y + f.h);
                extent_w = extent_w.max(f.x + f.w);
                continue;
            }
            // intrinsic size only when anchors / HeightForWidth don't decide (lazy; same result)
            let mut sz: Option<Size> = None;
            let mut size = |cx: &mut Ui| *sz.get_or_insert_with(|| cx.size_of(c));
            let (mut top, mut left) = (0.0, 0.0);
            let mut w_ctx = None;
            let mut right = false;
            if let Some(a) = anchors {
                top = a.top.unwrap_or(0.0);
                left = a.left.unwrap_or(0.0);
                right = a.right.is_some();
                if let (Some(l), Some(r)) = (a.left, a.right) {
                    w_ctx = Some(width - l - r);
                }
            }
            let w_ctx = match (w_ctx, ew) {
                (Some(v), _) => v,
                (None, Some(v)) => v,
                (None, None) => size(cx).w,
            };
            let h = match eh {
                Some(v) => v,
                None => match cx.height_for_width(c, w_ctx.max(0.0)) {
                    Some(v) => v,
                    None => size(cx).h,
                },
            };
            extent = extent.max(top + h);
            let w = if right {
                0.0
            } else {
                match ew {
                    Some(v) => v,
                    None => size(cx).w,
                }
            };
            extent_w = extent_w.max(left + w);
        }
        (extent, extent_w)
    }
}

impl Widget for ScrollView {
    fn has_custom_intrinsic_size(&self) -> bool {
        false
    }
    fn may_wrap(&self) -> bool {
        false
    }

    fn layout_children(&mut self, cx: &mut Ui, id: WidgetId) {
        let b = cx.bounds(id);
        let (mut extent, mut extent_w) = self.extent(cx, id, self.content_width(b));
        let over = extent + self.content_inset_bottom - self.scroller.viewport(b).h > 0.5;
        if over != self.gutter {
            self.gutter = over;
            (extent, extent_w) = self.extent(cx, id, self.content_width(b));
        }
        let cw = self.content_width(b);
        let s = &mut self.scroller;
        let pinned = self.stick_bottom && (s.content_h == 0.0 || s.scroll_y >= self.last_max - 1.0);
        s.content_h = extent + self.content_inset_bottom;
        s.content_w = extent_w;
        if pinned {
            s.scroll_y = s.max_scroll(b);
        }
        s.clamp_scroll(b);
        self.last_max = s.max_scroll(b);
        let p = gfx::r(
            b.x - s.scroll_x,
            b.y - s.scroll_y,
            s.content_w.max(cw),
            s.content_h.max(b.h),
        );
        cx.layout_into(id, p);
    }

    fn paint_overlay(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        self.scroller.paint_thumbs(dl, cx.bounds(id));
    }

    fn hit_test(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) -> Option<WidgetId> {
        let b = cx.bounds(id);
        if !contains(b, x, y) {
            return None;
        }
        if self.scroller.thumb_rect(b).is_some_and(|t| contains(t, x, y)) {
            return Some(id);
        }
        if self.scroller.h_thumb_rect(b).is_some_and(|t| contains(t, x, y)) {
            return Some(id);
        }
        cx.hit_test_kids(id, x, y)
    }

    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32, _detail: i32) {
        self.scroller.thumb_down(cx, id, x, y);
    }
    fn on_pointer_drag(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        self.scroller.thumb_drag(cx, id, x, y);
    }
    fn on_pointer_up(&mut self, cx: &mut Ui, id: WidgetId, _x: f32, _y: f32) {
        self.scroller.thumb_up(cx, id);
    }

    fn is_scroll_target(&self) -> bool {
        true
    }
    fn is_scroll_view(&self) -> bool {
        true
    }
    fn scrollable(&self, cx: &Ui, id: WidgetId) -> bool {
        self.scroller.scrollable(cx.bounds(id))
    }
    fn scrollable_x(&self, cx: &Ui, id: WidgetId) -> bool {
        self.scroller.scrollable_x(cx.bounds(id))
    }
    fn scroll_by(&mut self, cx: &mut Ui, id: WidgetId, dy: f32) {
        self.scroller.scroll_by(cx, id, dy);
    }
    fn scroll_by_x(&mut self, cx: &mut Ui, id: WidgetId, dx: f32) {
        self.scroller.scroll_by_x(cx, id, dx);
    }
    fn scroll_y(&self) -> f32 {
        self.scroller.scroll_y
    }
}
