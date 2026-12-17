//! Port of terminal/ui/controls.go: Progress, Slider, RadioGroup, Tabs.

use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use caution_gfx::{self as gfx, DisplayList, Font, FontOpts, RectOpts};

use crate::metrics::metrics;
use crate::semantics::{Role, Semantic};
use crate::theme::{color, T};
use crate::ui::Ui;
use crate::widget::{contains, paint_focus_ring, Key, Size, Widget, WidgetId};
use crate::widgets::ceil32;

pub static CTRL_FONT: LazyLock<Font> = LazyLock::new(|| gfx::new_font(13.0, FontOpts::default()));
pub static TAB_FONT: LazyLock<Font> = LazyLock::new(|| gfx::new_font(13.0, FontOpts { weight: 600, ..Default::default() }));

// ---------------------------------------------------------------------------
// Progress

#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub value: f32,
}

impl Progress {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Widget for Progress {
    fn intrinsic_size(&mut self, _cx: &mut Ui, _id: WidgetId) -> Size {
        Size { w: 220.0, h: 6.0 }
    }

    fn semantics(&self, _cx: &Ui, _id: WidgetId) -> Option<Semantic> {
        Some(Semantic { role: Role::Text, label: format!("progress: {}%", (self.value * 100.0 + 0.5) as i32), ..Default::default() })
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let b = cx.bounds(id);
        let r = gfx::corner_radius(b.h / 2.0);
        dl.rect(b, color(T::PanelInset), RectOpts { radius: r, border_width: metrics().border_width, border_color: Some(color(T::EdgeSoft)) });
        let v = self.value.max(0.0).min(1.0);
        if v > 0.0 {
            dl.fill(gfx::r(b.x, b.y, b.h.max(b.w * v), b.h), color(T::Accent), r);
        }
    }
}

// ---------------------------------------------------------------------------
// Slider

pub type F32Cb = Option<Rc<dyn Fn(&mut Ui, f32)>>;

pub struct Slider {
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub value: f32,
    pub on_input: F32Cb,
    pub on_commit: F32Cb,
    pub dragging: bool,
    hovered: bool,
}

impl Default for Slider {
    fn default() -> Self {
        Slider { min: 0.0, max: 1.0, step: 0.0, value: 0.0, on_input: None, on_commit: None, dragging: false, hovered: false }
    }
}

impl Slider {
    pub fn new() -> Self {
        Self::default()
    }

    fn span(&self) -> f32 {
        let d = self.max - self.min;
        if d != 0.0 {
            d
        } else {
            1.0
        }
    }

    fn ratio(&self) -> f32 {
        ((self.value - self.min) / self.span()).max(0.0).min(1.0)
    }

    fn value_at(&self, cx: &Ui, id: WidgetId, x: f32) -> f32 {
        let b = cx.bounds(id);
        let thumb_r = metrics().slider_thumb;
        let usable = (b.w - thumb_r * 2.0).max(1.0);
        let mut v = self.min + ((x - b.x - thumb_r) / usable).max(0.0).min(1.0) * self.span();
        if self.step > 0.0 {
            v = self.min + ((v - self.min) / self.step + 0.5) as i32 as f32 * self.step;
        }
        v.max(self.min).min(self.max)
    }

    pub fn set_value(&mut self, cx: &mut Ui, id: WidgetId, v: f32, commit: bool) {
        if v != self.value {
            self.value = v;
            cx.invalidate_widget(id);
            if let Some(f) = self.on_input.clone() {
                f(cx, v);
            }
        }
        if commit {
            if let Some(f) = self.on_commit.clone() {
                f(cx, self.value);
            }
        }
    }
}

impl Widget for Slider {
    fn intrinsic_size(&mut self, _cx: &mut Ui, _id: WidgetId) -> Size {
        Size { w: 220.0, h: 24.0f32.max(metrics().slider_thumb * 2.0 + 4.0) }
    }
    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }
    fn focusable(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }

    fn semantics(&self, _cx: &Ui, _id: WidgetId) -> Option<Semantic> {
        let mut label = String::from("slider: ");
        // Go %g
        let _ = write!(label, "{}", fmt_g(self.value));
        Some(Semantic { role: Role::Text, label, ..Default::default() })
    }

    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, x: f32, _y: f32, _detail: i32) {
        self.dragging = true;
        let v = self.value_at(cx, id, x);
        self.set_value(cx, id, v, false);
    }

    fn on_pointer_drag(&mut self, cx: &mut Ui, id: WidgetId, x: f32, _y: f32) {
        if self.dragging {
            let v = self.value_at(cx, id, x);
            self.set_value(cx, id, v, false);
        }
    }

    fn on_pointer_up(&mut self, cx: &mut Ui, id: WidgetId, _x: f32, _y: f32) {
        if self.dragging {
            self.dragging = false;
            let v = self.value;
            self.set_value(cx, id, v, true);
        }
    }

    fn on_key(&mut self, cx: &mut Ui, id: WidgetId, k: &Key) -> bool {
        let nudge = if self.step > 0.0 { self.step } else { self.span() / 100.0 };
        let v = match k.name.as_str() {
            "Left" | "Down" => self.value - nudge,
            "Right" | "Up" => self.value + nudge,
            "Home" => self.min,
            "End" => self.max,
            _ => return false,
        };
        let v = v.max(self.min).min(self.max);
        self.set_value(cx, id, v, true);
        true
    }

    fn on_hover_change(&mut self, cx: &mut Ui, id: WidgetId, hovered: bool) {
        self.hovered = hovered;
        cx.invalidate_widget(id);
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let b = cx.bounds(id);
        let m = metrics();
        let (thumb_r, track_h) = (m.slider_thumb, m.slider_track);
        let cy = b.y + b.h / 2.0;
        let track = gfx::r(b.x + thumb_r, cy - track_h / 2.0, b.w - thumb_r * 2.0, track_h);
        dl.rect(
            track,
            color(T::PanelInset),
            RectOpts { radius: gfx::corner_radius(track_h / 2.0), border_width: m.border_width, border_color: Some(color(T::EdgeSoft)) },
        );
        let tx = track.x + track.w * self.ratio();
        if tx > track.x {
            dl.fill(gfx::r(track.x, track.y, tx - track.x, track.h), color(T::Accent), gfx::corner_radius(track_h / 2.0));
        }
        let thumb = gfx::r(tx - thumb_r, cy - thumb_r, thumb_r * 2.0, thumb_r * 2.0);
        if cx.show_focus_ring(id) {
            paint_focus_ring(dl, thumb, thumb_r);
        }
        dl.shadow(thumb, gfx::with_alpha(gfx::BLACK, 0.4), 6.0, gfx::corner_radius(thumb_r), 0.0, 2.0);
        let mut fill = color(T::Accent);
        if self.dragging {
            fill = gfx::mix(fill, gfx::BLACK, 0.15);
        } else if self.hovered {
            fill = gfx::mix(fill, gfx::WHITE, 0.12);
        }
        dl.rect(thumb, fill, RectOpts { radius: gfx::corner_radius(thumb_r), border_width: m.border_width * 2.0, border_color: Some(gfx::WHITE) });
    }
}

/// Go `%g` for float32 (shortest digits): exponent form when exp < -4 or exp >= 6.
fn fmt_g(v: f32) -> String {
    if v == 0.0 || !v.is_finite() {
        return format!("{v}");
    }
    let e = format!("{v:e}");
    let (m, ex) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = ex.parse().unwrap_or(0);
    if !(-4..6).contains(&exp) {
        let sign = if exp < 0 { '-' } else { '+' };
        return format!("{m}e{sign}{:02}", exp.abs());
    }
    format!("{v}")
}

// ---------------------------------------------------------------------------
// RadioGroup

fn radio_d() -> f32 {
    metrics().checkbox_size - 2.0
}

pub type IndexCb = Option<Rc<dyn Fn(&mut Ui, i32)>>;

pub struct RadioGroup {
    pub options: Vec<Arc<str>>,
    pub selected: i32,
    pub on_select: IndexCb,
    hover_row: i32,
}

impl Default for RadioGroup {
    fn default() -> Self {
        RadioGroup { options: Vec::new(), selected: -1, on_select: None, hover_row: -1 }
    }
}

impl RadioGroup {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pick(&mut self, cx: &mut Ui, id: WidgetId, i: i32) {
        if i < 0 || i >= self.options.len() as i32 || i == self.selected {
            return;
        }
        self.selected = i;
        cx.widget_sound(id, "toggle");
        cx.invalidate_widget(id);
        if let Some(f) = self.on_select.clone() {
            f(cx, i);
        }
    }

    fn row_at(&self, cx: &Ui, id: WidgetId, y: f32) -> i32 {
        let i = ((y - cx.bounds(id).y) / metrics().row_height) as i32;
        // Go int() truncates toward zero: -0.5 → 0 is in range, as in Go
        if i >= 0 && i < self.options.len() as i32 {
            i
        } else {
            -1
        }
    }
}

impl Widget for RadioGroup {
    fn intrinsic_size(&mut self, cx: &mut Ui, _id: WidgetId) -> Size {
        let mut w: f32 = 0.0;
        for o in &self.options {
            w = w.max(ceil32(cx.measure(&CTRL_FONT, o).width));
        }
        let m = metrics();
        Size { w: radio_d() + m.space_gap + w, h: self.options.len() as f32 * m.row_height }
    }
    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }
    fn focusable(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }

    fn semantics(&self, _cx: &Ui, _id: WidgetId) -> Option<Semantic> {
        let label = match self.options.get(self.selected.max(-1) as usize).filter(|_| self.selected >= 0) {
            Some(o) => o.to_string(),
            None => "none".into(),
        };
        Some(Semantic { role: Role::Text, label: format!("radio group: {label}"), ..Default::default() })
    }

    fn on_key(&mut self, cx: &mut Ui, id: WidgetId, k: &Key) -> bool {
        match k.name.as_str() {
            "Down" | "Right" => {
                let i = (self.options.len() as i32 - 1).min(self.selected + 1);
                self.pick(cx, id, i);
                true
            }
            "Up" | "Left" => {
                let i = 0.max(self.selected - 1);
                self.pick(cx, id, i);
                true
            }
            _ => false,
        }
    }

    fn on_pointer_up(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        if contains(cx.bounds(id), x, y) {
            let i = self.row_at(cx, id, y);
            self.pick(cx, id, i);
        }
    }

    fn on_pointer_hover(&mut self, cx: &mut Ui, id: WidgetId, _x: f32, y: f32) {
        let i = self.row_at(cx, id, y);
        if i != self.hover_row {
            self.hover_row = i;
            cx.invalidate_widget(id);
        }
    }

    fn on_hover_change(&mut self, cx: &mut Ui, id: WidgetId, hovered: bool) {
        if !hovered && self.hover_row != -1 {
            self.hover_row = -1;
            cx.invalidate_widget(id);
        }
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let b = cx.bounds(id);
        let m = metrics();
        let (d, row_h) = (radio_d(), m.row_height);
        let dot = 4.0f32.max(d - 10.0);
        let ring = cx.show_focus_ring(id);
        for (i, opt) in self.options.iter().enumerate() {
            let i = i as i32;
            let y = b.y + i as f32 * row_h;
            let cy = y + row_h / 2.0;
            let circle = gfx::r(b.x, cy - d / 2.0, d, d);
            if i == self.selected && ring {
                paint_focus_ring(dl, circle, d / 2.0);
            }
            if i == self.selected {
                dl.fill(circle, color(T::Accent), gfx::corner_radius(d / 2.0));
                dl.fill(gfx::r(circle.x + (d - dot) / 2.0, circle.y + (d - dot) / 2.0, dot, dot), gfx::WHITE, gfx::corner_radius(dot / 2.0));
            } else {
                let mut edge = color(T::ControlEdge);
                if i == self.hover_row {
                    edge = gfx::mix(edge, gfx::WHITE, 0.25);
                }
                dl.rect(
                    circle,
                    color(T::PanelInset),
                    RectOpts { radius: gfx::corner_radius(d / 2.0), border_width: m.border_width * 1.5, border_color: Some(edge) },
                );
            }
            let mm = cx.measure(&CTRL_FONT, opt);
            let ink = if i == self.selected { color(T::Ink) } else { color(T::InkDim) };
            dl.text(opt.clone(), b.x + d + m.space_gap, cy - (mm.ascent + mm.descent) / 2.0, CTRL_FONT.clone(), ink);
        }
    }
}

// ---------------------------------------------------------------------------
// Tabs

fn tab_pad() -> f32 {
    metrics().control_pad_x
}

fn tabs_h() -> f32 {
    metrics().control_height + 2.0
}

pub struct Tabs {
    pub options: Vec<Arc<str>>,
    pub selected: i32,
    pub on_select: IndexCb,
    hover_tab: i32,
}

impl Default for Tabs {
    fn default() -> Self {
        Tabs { options: Vec::new(), selected: 0, on_select: None, hover_tab: -1 }
    }
}

impl Tabs {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pick(&mut self, cx: &mut Ui, id: WidgetId, i: i32) {
        if i < 0 || i >= self.options.len() as i32 || i == self.selected {
            return;
        }
        self.selected = i;
        cx.widget_sound(id, "select");
        cx.invalidate_widget(id);
        if let Some(f) = self.on_select.clone() {
            f(cx, i);
        }
    }

    fn tab_at(&self, cx: &Ui, id: WidgetId, x: f32) -> i32 {
        let mut tx = cx.bounds(id).x;
        for (i, o) in self.options.iter().enumerate() {
            let w = ceil32(cx.measure(&TAB_FONT, o).width) + tab_pad() * 2.0;
            if x >= tx && x < tx + w {
                return i as i32;
            }
            tx += w;
        }
        -1
    }
}

impl Widget for Tabs {
    fn intrinsic_size(&mut self, cx: &mut Ui, _id: WidgetId) -> Size {
        let mut w = 0.0;
        for o in &self.options {
            w += ceil32(cx.measure(&TAB_FONT, o).width) + tab_pad() * 2.0;
        }
        Size { w, h: tabs_h() }
    }
    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }
    fn focusable(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }

    fn on_key(&mut self, cx: &mut Ui, id: WidgetId, k: &Key) -> bool {
        match k.name.as_str() {
            "Right" => {
                let i = (self.options.len() as i32 - 1).min(self.selected + 1);
                self.pick(cx, id, i);
                true
            }
            "Left" => {
                let i = 0.max(self.selected - 1);
                self.pick(cx, id, i);
                true
            }
            _ => false,
        }
    }

    fn on_pointer_up(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        if contains(cx.bounds(id), x, y) {
            let i = self.tab_at(cx, id, x);
            self.pick(cx, id, i);
        }
    }

    fn on_pointer_hover(&mut self, cx: &mut Ui, id: WidgetId, x: f32, _y: f32) {
        let i = self.tab_at(cx, id, x);
        if i != self.hover_tab {
            self.hover_tab = i;
            cx.invalidate_widget(id);
        }
    }

    fn on_hover_change(&mut self, cx: &mut Ui, id: WidgetId, hovered: bool) {
        if !hovered && self.hover_tab != -1 {
            self.hover_tab = -1;
            cx.invalidate_widget(id);
        }
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let b = cx.bounds(id);
        let m = metrics();
        let hair = m.border_width;
        dl.fill(gfx::r(b.x, b.y + b.h - hair, b.w, hair), color(T::EdgeSoft), gfx::Corners::default());
        let ring = cx.show_focus_ring(id);
        let pad = tab_pad();
        let mut tx = b.x;
        for (i, opt) in self.options.iter().enumerate() {
            let i = i as i32;
            let mm = cx.measure(&TAB_FONT, opt);
            let w = ceil32(mm.width) + pad * 2.0;
            let sel = i == self.selected;
            if sel && ring {
                paint_focus_ring(dl, gfx::r(tx + 4.0, b.y + 4.0, w - 8.0, b.h - 8.0), m.radius_control);
            }
            let ink = if sel || i == self.hover_tab { color(T::Ink) } else { color(T::InkDim) };
            dl.text(opt.clone(), tx + pad, b.y + (b.h - (mm.ascent + mm.descent)) / 2.0 - 1.0, TAB_FONT.clone(), ink);
            if sel {
                dl.fill(gfx::r(tx + pad - 4.0, b.y + b.h - 2.0, w - pad * 2.0 + 8.0, 2.0), color(T::Accent), gfx::corner_radius(1.0));
            }
            tx += w;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use std::cell::RefCell;

    fn mounted<W: Widget>(u: &mut Ui, w: W, r: gfx::Rect) -> WidgetId {
        let id = u.create(w);
        u.set_root(id);
        u.build_frame(800.0, 600.0);
        u.set_bounds(id, r);
        id
    }

    #[test]
    fn slider_drag_steps_and_commits() {
        let mut u = fake_ui();
        let inputs: Rc<RefCell<Vec<f32>>> = Rc::default();
        let commits: Rc<RefCell<Vec<f32>>> = Rc::default();
        let (i2, c2) = (inputs.clone(), commits.clone());
        let s = Slider {
            min: 0.0,
            max: 10.0,
            step: 1.0,
            on_input: Some(Rc::new(move |_, v| i2.borrow_mut().push(v))),
            on_commit: Some(Rc::new(move |_, v| c2.borrow_mut().push(v))),
            ..Default::default()
        };
        let id = mounted(&mut u, s, gfx::r(0.0, 0.0, 116.0, 24.0)); // usable = 100
        u.with_widget(id, |w, cx| {
            w.on_pointer_down(cx, id, 8.0 + 34.0, 12.0, 1);
            w.on_pointer_drag(cx, id, 8.0 + 36.0, 12.0);
            w.on_pointer_drag(cx, id, 8.0 + 500.0, 12.0);
            w.on_pointer_up(cx, id, 0.0, 0.0);
        });
        assert_eq!(*inputs.borrow(), vec![3.0, 4.0, 10.0]);
        assert_eq!(*commits.borrow(), vec![10.0]);
        u.with_widget(id, |w, cx| {
            w.on_key(cx, id, &Key::named("Left"));
            w.on_key(cx, id, &Key::named("Home"));
        });
        assert_eq!(*commits.borrow(), vec![10.0, 9.0, 0.0]);
    }

    #[test]
    fn radio_and_tabs_pick() {
        let mut u = fake_ui();
        let mut rg = RadioGroup::new();
        rg.options = vec!["a".into(), "b".into(), "c".into()];
        let picks: Rc<RefCell<Vec<i32>>> = Rc::default();
        let p2 = picks.clone();
        rg.on_select = Some(Rc::new(move |_, i| p2.borrow_mut().push(i)));
        let id = mounted(&mut u, rg, gfx::r(0.0, 0.0, 100.0, 84.0));
        u.with_widget(id, |w, cx| {
            w.on_pointer_up(cx, id, 5.0, 30.0); // row 1
            w.on_key(cx, id, &Key::named("Down"));
            w.on_key(cx, id, &Key::named("Down")); // clamped, no repeat
            w.on_key(cx, id, &Key::named("Up"));
        });
        assert_eq!(*picks.borrow(), vec![1, 2, 1]);

        let mut tabs = Tabs::new();
        tabs.options = vec!["ab".into(), "cd".into()];
        let tp: Rc<RefCell<Vec<i32>>> = Rc::default();
        let t2 = tp.clone();
        tabs.on_select = Some(Rc::new(move |_, i| t2.borrow_mut().push(i)));
        let id = mounted(&mut u, tabs, gfx::r(0.0, 0.0, 200.0, 34.0));
        // tab 0 width = 14 + 32 = 46
        u.with_widget(id, |w, cx| {
            w.on_pointer_up(cx, id, 50.0, 10.0);
            w.on_pointer_up(cx, id, 50.0, 10.0);
            w.on_key(cx, id, &Key::named("Left"));
        });
        assert_eq!(*tp.borrow(), vec![1, 0]);
    }

    #[test]
    fn semantics_labels() {
        let mut u = fake_ui();
        let p = mounted(&mut u, Progress { value: 0.426 }, gfx::r(0.0, 0.0, 10.0, 6.0));
        let s = u.with_widget(p, |w, cx| w.semantics(cx, p)).flatten().unwrap();
        assert_eq!(s.label, "progress: 43%");
        let sl = mounted(&mut u, Slider { value: 0.25, ..Default::default() }, gfx::r(0.0, 0.0, 10.0, 6.0));
        let s = u.with_widget(sl, |w, cx| w.semantics(cx, sl)).flatten().unwrap();
        assert_eq!(s.label, "slider: 0.25");
        let rg = mounted(&mut u, RadioGroup::new(), gfx::r(0.0, 0.0, 10.0, 6.0));
        let s = u.with_widget(rg, |w, cx| w.semantics(cx, rg)).flatten().unwrap();
        assert_eq!(s.label, "radio group: none");
        assert_eq!(fmt_g(1.5e-5), "1.5e-05");
        assert_eq!(fmt_g(3.0), "3");
        assert_eq!(fmt_g(1e6), "1e+06");
        assert_eq!(fmt_g(123456.5), "123456.5");
    }

    #[test]
    fn progress_paint() {
        let mut u = fake_ui();
        let p = mounted(&mut u, Progress { value: 0.01 }, gfx::r(0.0, 0.0, 200.0, 6.0));
        let mut dl = DisplayList::new();
        u.with_widget(p, |w, cx| w.paint_self(cx, p, &mut dl));
        let fill = fills_of(&dl.cmds, color(T::Accent));
        assert_eq!(fill, vec![gfx::r(0.0, 0.0, 6.0, 6.0)], "min width is the bar height");
    }
}
