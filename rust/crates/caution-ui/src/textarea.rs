//! Port of terminal/ui/textarea.go: multi-line text input built on TextField
//! (Go embeds TextField; here `TextArea` derefs to its `field`).
//!
//! Wrapping goes through `caution_text::WrapCache` (incremental re-wrap on edit).
//! Per-line `Arc<str>` texts and rune offsets are cached with the wrap, so a
//! steady-state paint allocates nothing.

use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use caution_gfx::{self as gfx, DisplayList, Rect, RectOpts};
use caution_text::{self as text, Line, WrapCache};

use crate::metrics::metrics;
use crate::semantics::Semantic;
use crate::textfield::{nearest_boundary, rune_boundary_xs, tf_pad_x, TextField};
use crate::theme::{color, T};
use crate::ui::Ui;
use crate::widget::{contains, paint_focus_ring, Key, Size, TextInput, Widget, WidgetId};
use crate::widgets::{abs32, ceil32, line_metrics};

pub const TA_PAD_Y: f32 = 8.0;
/// Go containers.go `scrollGutter`.
const SCROLL_GUTTER: f32 = 10.0;

#[derive(Default)]
struct TaCache {
    valid: bool,
    value: String,
    font_key: Arc<str>,
    epoch: i32,
    w: f32,
    lines: Vec<Line>,
    rstart: Vec<usize>,
    rend: Vec<usize>,
    texts: Vec<Arc<str>>,
}

pub struct TextArea {
    pub field: TextField,
    pub rows: i32,
    pub max_rows: i32,
    pub enter_sends: bool,
    pub on_height: Option<Rc<dyn Fn(&mut Ui, f32)>>,

    pub scroll_y: f32,
    shown_h: f32,
    thumb_grab: Option<f32>,
    seen_sel: usize,
    seen_value: String,
    seen_h: f32,
    goal_x: Option<f32>,
    cache: TaCache,
    wrap: WrapCache,
    lxs: Vec<f32>,
}

impl Deref for TextArea {
    type Target = TextField;
    fn deref(&self) -> &TextField {
        &self.field
    }
}
impl DerefMut for TextArea {
    fn deref_mut(&mut self) -> &mut TextField {
        &mut self.field
    }
}

impl Default for TextArea {
    fn default() -> Self {
        Self::new()
    }
}

impl TextArea {
    pub fn new() -> Self {
        TextArea {
            field: TextField::new(),
            rows: 4,
            max_rows: 0,
            enter_sends: false,
            on_height: None,
            scroll_y: 0.0,
            shown_h: 0.0,
            thumb_grab: None,
            seen_sel: 0,
            seen_value: String::new(),
            seen_h: 0.0,
            goal_x: None,
            cache: TaCache::default(),
            wrap: WrapCache::default(),
            lxs: Vec::new(),
        }
    }

    fn metrics(&mut self, cx: &Ui) -> (f32, f32) {
        let f = self.field.font();
        line_metrics(cx, &f)
    }

    fn height_of(&mut self, cx: &Ui, rows: i32) -> f32 {
        let (line_h, adv) = self.metrics(cx);
        ceil32(TA_PAD_Y * 2.0 + line_h + (rows - 1) as f32 * adv)
    }

    fn rows_at(&mut self, cx: &Ui, id: WidgetId, w: f32) -> i32 {
        let lo = self.rows.max(1);
        let hi = lo.max(self.max_rows);
        if hi == lo || w <= 0.0 {
            return lo;
        }
        let n = if abs32(w - cx.bounds(id).w) < 0.5 {
            self.lines(cx, id);
            self.cache.lines.len()
        } else {
            let f = self.field.font();
            text::wrap(&mut |s: &str| cx.measure(&f, s).width, &self.field.value, (w - tf_pad_x() * 2.0).max(1.0)).len()
        };
        (n as i32).max(lo).min(hi)
    }

    pub fn force_clear(&mut self, cx: &mut Ui, id: WidgetId) {
        self.field.force_clear(cx, id);
        self.scroll_y = 0.0;
        self.goal_x = None;
    }

    /// Ensure the wrap cache matches value/font/epoch/width (Go `lines()`).
    fn lines(&mut self, cx: &Ui, id: WidgetId) {
        let w = (cx.bounds(id).w - tf_pad_x() * 2.0).max(1.0);
        let f = self.field.font();
        let epoch = cx.measure_epoch();
        let c = &mut self.cache;
        if c.valid && c.value == self.field.value && c.font_key == f.key && c.epoch == epoch && abs32(c.w - w) < 0.5 {
            return;
        }
        if !c.valid || c.font_key != f.key || c.epoch != epoch {
            self.wrap = WrapCache::default();
        }
        let value = &self.field.value;
        let ls = self.wrap.wrap(&mut |s: &str| cx.measure(&f, s).width, value, w);
        c.valid = true;
        c.value.clone_from(value);
        c.font_key = f.key.clone();
        c.epoch = epoch;
        c.w = w;
        c.lines.clear();
        c.lines.extend_from_slice(ls);
        c.rstart.clear();
        c.rend.clear();
        c.texts.clear();
        let (mut bo, mut ro) = (0usize, 0usize);
        let mut advance_to = |target: usize| {
            for ch in value[bo..target.max(bo)].chars() {
                bo += ch.len_utf8();
                ro += 1;
            }
            ro
        };
        for ln in &c.lines {
            c.rstart.push(advance_to(ln.start));
            c.rend.push(advance_to(ln.end));
            c.texts.push(Arc::from(&value[ln.start..ln.end]));
        }
    }

    fn line_of(&self, r: usize) -> usize {
        let mut li = 0;
        for (i, &s) in self.cache.rstart.iter().enumerate() {
            if s <= r {
                li = i;
            } else {
                break;
            }
        }
        li
    }

    /// Boundary xs of wrapped line `i` into `self.lxs`.
    fn line_run(&mut self, cx: &Ui, i: usize) {
        let f = self.field.font();
        let run = cx.measure(&f, &self.cache.texts[i]);
        rune_boundary_xs(&run, self.cache.rend[i] - self.cache.rstart[i], &mut self.lxs);
    }

    fn caret_pos(&mut self, cx: &Ui, r: usize) -> (usize, f32) {
        if self.cache.lines.is_empty() {
            return (0, 0.0);
        }
        let li = self.line_of(r);
        self.line_run(cx, li);
        let local = (r as isize - self.cache.rstart[li] as isize).clamp(0, self.lxs.len() as isize - 1) as usize;
        (li, self.lxs[local])
    }

    fn rune_at_point(&mut self, cx: &Ui, id: WidgetId, x: f32, y: f32) -> usize {
        self.lines(cx, id);
        if self.cache.lines.is_empty() {
            return 0;
        }
        let (_, adv) = self.metrics(cx);
        let b = cx.bounds(id);
        let local_y = y - (b.y + TA_PAD_Y) + self.scroll_y;
        let li = ((local_y / adv) as i32).clamp(0, self.cache.lines.len() as i32 - 1) as usize;
        self.line_run(cx, li);
        let lx = x - (b.x + tf_pad_x());
        self.cache.rstart[li] + nearest_boundary(&self.lxs, lx)
    }

    fn line_start(&mut self, cx: &Ui, id: WidgetId, r: usize) -> usize {
        self.lines(cx, id);
        if self.cache.lines.is_empty() {
            return 0;
        }
        self.cache.rstart[self.line_of(r)]
    }

    fn line_end(&mut self, cx: &Ui, id: WidgetId, r: usize) -> usize {
        self.lines(cx, id);
        if self.cache.lines.is_empty() {
            return 0;
        }
        self.cache.rend[self.line_of(r)]
    }

    fn vertical_move(&mut self, cx: &mut Ui, id: WidgetId, dir: isize, extend: bool) {
        self.lines(cx, id);
        let (li, mut x) = self.caret_pos(cx, self.field.sel_end);
        if let Some(g) = self.goal_x {
            x = g;
        }
        self.goal_x = Some(x);
        let target = li as isize + dir;
        let to = if target < 0 {
            0
        } else if target as usize >= self.cache.lines.len() {
            self.field.value.chars().count()
        } else {
            let t = target as usize;
            self.line_run(cx, t);
            self.cache.rstart[t] + nearest_boundary(&self.lxs, x)
        };
        self.field.move_caret(cx, id, to as isize, extend);
    }

    pub fn sync_from_host(&mut self, cx: &mut Ui, id: WidgetId, value: &str, sel_start: usize, sel_end: usize, typed: bool) {
        if sel_start != self.field.sel_start || sel_end != self.field.sel_end {
            self.goal_x = None;
        }
        self.field.sync_from_host(cx, id, value, sel_start, sel_end, typed);
    }

    fn host_key(&mut self, cx: &mut Ui, id: WidgetId, k: &Key) -> bool {
        let plain = !k.meta && !k.ctrl && !k.alt;
        match k.name.as_str() {
            "Up" if plain => {
                self.vertical_move(cx, id, -1, k.shift);
                true
            }
            "Down" if plain => {
                self.vertical_move(cx, id, 1, k.shift);
                true
            }
            "Enter" if k.meta || k.ctrl || (self.enter_sends && plain && !k.shift) => {
                self.field.submit(cx);
                true
            }
            "Escape" => !self.enter_sends && self.field.revert(cx, id),
            _ => false,
        }
    }

    fn key(&mut self, cx: &mut Ui, id: WidgetId, k: &Key) -> bool {
        if cx.host_text {
            return self.host_key(cx, id, k);
        }
        let n = self.field.value.chars().count();
        let (s, e) = self.field.sel_range();
        let cmdish = k.meta || k.ctrl;
        let vertical = k.name == "Up" || k.name == "Down";
        if !vertical {
            self.goal_x = None;
        }
        let end = self.field.sel_end;
        match k.name.as_str() {
            "Enter" => {
                if cmdish || (self.enter_sends && !k.shift && !k.alt) {
                    self.field.submit(cx);
                    return true;
                }
                self.field.edit(cx, id, s, e, "\n");
                return true;
            }
            "Backspace" => {
                if s != e {
                    self.field.edit(cx, id, s, e, "");
                } else if k.meta {
                    let ls = self.line_start(cx, id, end);
                    self.field.edit(cx, id, ls, end, "");
                } else if k.alt {
                    let w = self.field.word_left(end);
                    self.field.edit(cx, id, w, end, "");
                } else if end > 0 {
                    self.field.edit(cx, id, end - 1, end, "");
                }
                return true;
            }
            "Delete" => {
                if s != e {
                    self.field.edit(cx, id, s, e, "");
                } else if end < n {
                    self.field.edit(cx, id, end, end + 1, "");
                }
                return true;
            }
            "Left" => {
                let to = if k.meta {
                    self.line_start(cx, id, end) as isize
                } else if k.alt {
                    self.field.word_left(end) as isize
                } else if s != e && !k.shift {
                    s as isize
                } else {
                    end as isize - 1
                };
                self.field.move_caret(cx, id, to, k.shift);
                return true;
            }
            "Right" => {
                let to = if k.meta {
                    self.line_end(cx, id, end)
                } else if k.alt {
                    self.field.word_right(end)
                } else if s != e && !k.shift {
                    e
                } else {
                    end + 1
                };
                self.field.move_caret(cx, id, to as isize, k.shift);
                return true;
            }
            "Up" => {
                if k.meta {
                    self.field.move_caret(cx, id, 0, k.shift);
                } else {
                    self.vertical_move(cx, id, -1, k.shift);
                }
                return true;
            }
            "Down" => {
                if k.meta {
                    self.field.move_caret(cx, id, n as isize, k.shift);
                } else {
                    self.vertical_move(cx, id, 1, k.shift);
                }
                return true;
            }
            "Home" => {
                let to = self.line_start(cx, id, end);
                self.field.move_caret(cx, id, to as isize, k.shift);
                return true;
            }
            "End" => {
                let to = self.line_end(cx, id, end);
                self.field.move_caret(cx, id, to as isize, k.shift);
                return true;
            }
            "a" if cmdish => {
                self.field.select_all(cx, id);
                return true;
            }
            "c" if cmdish && s != e => {
                self.field.write_clipboard(cx, s, e);
                return true;
            }
            "x" if cmdish => {
                if s != e {
                    self.field.write_clipboard(cx, s, e);
                    self.field.edit(cx, id, s, e, "");
                }
                return true;
            }
            "v" if cmdish => {
                self.field.paste(cx, id, true);
                return true;
            }
            "z" if cmdish => {
                if k.shift {
                    self.field.redo_edit(cx, id);
                } else {
                    self.field.undo_edit(cx, id);
                }
                return true;
            }
            "Escape" => return !self.enter_sends && self.field.revert(cx, id),
            _ => {}
        }
        false
    }

    fn content_h(&mut self, cx: &Ui, id: WidgetId) -> f32 {
        let (line_h, adv) = self.metrics(cx);
        self.lines(cx, id);
        let n = self.cache.lines.len().max(1);
        line_h + (n - 1) as f32 * adv
    }

    fn max_scroll(&mut self, cx: &Ui, id: WidgetId) -> f32 {
        (self.content_h(cx, id) - (cx.bounds(id).h - TA_PAD_Y * 2.0)).max(0.0)
    }

    fn thumb_rect(&mut self, cx: &Ui, id: WidgetId) -> Option<Rect> {
        let max_s = self.max_scroll(cx, id);
        if max_s <= 0.5 {
            return None;
        }
        let b = cx.bounds(id);
        let track = b.h - 8.0;
        let h = (track * ((b.h - TA_PAD_Y * 2.0) / self.content_h(cx, id))).max(28.0);
        let y = b.y + 4.0 + (self.scroll_y / max_s) * (track - h);
        Some(gfx::r(b.x + b.w - SCROLL_GUTTER, y, 6.0, h))
    }

    fn paint(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let b = cx.bounds(id);
        let m = metrics();
        if cx.show_focus_ring(id) {
            paint_focus_ring(dl, b, m.radius_control);
        }
        let focused = self.field.focused;
        let (border, bw) = if focused { (color(T::Accent), m.border_width * 1.5) } else { (color(T::ControlEdge), m.border_width) };
        dl.rect(b, color(T::PanelInset), RectOpts { radius: gfx::corner_radius(m.radius_control), border_width: bw, border_color: Some(border) });

        let (line_h, adv) = self.metrics(cx);
        self.lines(cx, id);
        let inner_h = b.h - TA_PAD_Y * 2.0;

        let moved = self.field.sel_end != self.seen_sel || self.field.value != self.seen_value || b.h != self.seen_h;
        self.seen_sel = self.field.sel_end;
        if self.field.value != self.seen_value {
            self.seen_value.clone_from(&self.field.value);
        }
        self.seen_h = b.h;
        if focused && moved && !self.cache.lines.is_empty() {
            let (li, _) = self.caret_pos(cx, self.field.sel_end);
            let cy = li as f32 * adv;
            if cy - self.scroll_y < 0.0 {
                self.scroll_y = cy;
            }
            if cy + line_h - self.scroll_y > inner_h {
                self.scroll_y = cy + line_h - inner_h;
            }
        }
        let content_h = self.content_h(cx, id);
        self.scroll_y = self.scroll_y.max(0.0).min((content_h - inner_h).max(0.0));
        let rows = self.rows_at(cx, id, b.w);
        let h = self.height_of(cx, rows);
        if h != self.shown_h {
            self.shown_h = h;
            if let Some(f) = self.on_height.clone() {
                f(cx, h);
            }
        }

        let text_x = b.x + tf_pad_x();
        let top_y = b.y + TA_PAD_Y - self.scroll_y;
        let font = self.field.font();

        dl.push_clip(gfx::inset(b, 1.5));
        if self.field.value.is_empty() && !self.field.placeholder.is_empty() {
            dl.text(self.field.placeholder.clone(), text_x, b.y + TA_PAD_Y, font.clone(), color(T::InkFaint));
        }
        let (s, e) = self.field.sel_range();
        let ink = color(T::Ink);
        for i in 0..self.cache.lines.len() {
            let y = top_y + i as f32 * adv;
            if y + line_h < b.y || y > b.y + b.h {
                continue;
            }
            if focused && s != e {
                let (rs, re) = (self.cache.rstart[i], self.cache.rend[i]);
                let la = s.max(rs);
                let lb = e.min(re);
                let empty = rs == re;
                if lb > la || (empty && s <= rs && e > re) {
                    self.line_run(cx, i);
                    let last = self.lxs.len() - 1;
                    let x0 = self.lxs[(la - rs).min(last)];
                    let x1 = if lb > la { self.lxs[(lb - rs).min(last)] } else { x0 + 4.0 };
                    dl.fill(
                        gfx::r(text_x + x0 - 1.0, y - 1.0, x1 - x0 + 2.0, line_h + 2.0),
                        gfx::with_alpha(color(T::Accent), 0.35),
                        gfx::corner_radius(2.0),
                    );
                }
            }
            dl.text(self.cache.texts[i].clone(), text_x, y, font.clone(), ink);
        }
        if focused && s == e && self.field.blink_on(cx) {
            let (li, x) = self.caret_pos(cx, self.field.sel_end);
            dl.fill(gfx::r(text_x + x, top_y + li as f32 * adv - 1.0, 1.5, line_h + 2.0), color(T::Accent), gfx::Corners::default());
        }
        dl.pop_clip();
        if let Some(t) = self.thumb_rect(cx, id) {
            let alpha = if self.thumb_grab.is_some() { 0.5 } else { 0.25 };
            dl.fill(t, gfx::with_alpha(color(T::Ink), alpha), gfx::corner_radius(3.0));
        }
    }

    fn select_line_or_word(&mut self, cx: &mut Ui, id: WidgetId, s: usize, e: usize) {
        self.field.sel_start = s;
        self.field.sel_end = e;
        self.field.anchor = s;
        self.field.touch(cx);
        cx.invalidate_widget(id);
    }
}

impl Widget for TextArea {
    fn intrinsic_size(&mut self, cx: &mut Ui, id: WidgetId) -> Size {
        let w = cx.bounds(id).w;
        let rows = self.rows_at(cx, id, w);
        Size { w: 280.0, h: self.height_of(cx, rows) }
    }

    fn height_for_width(&mut self, cx: &mut Ui, id: WidgetId, w: f32) -> Option<f32> {
        if self.max_rows <= self.rows {
            return None;
        }
        let rows = self.rows_at(cx, id, w);
        Some(self.height_of(cx, rows))
    }

    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }
    fn focusable(&self, cx: &Ui, id: WidgetId) -> bool {
        !cx.core(id).is_some_and(|c| c.disabled)
    }
    fn cursor(&self, _cx: &Ui, _id: WidgetId) -> &'static str {
        "text"
    }
    fn on_focus_change(&mut self, cx: &mut Ui, id: WidgetId, focused: bool) {
        self.field.focus_change(cx, id, focused);
    }
    fn on_char(&mut self, cx: &mut Ui, id: WidgetId, r: char) -> bool {
        self.field.char_input(cx, id, r)
    }
    fn on_key(&mut self, cx: &mut Ui, id: WidgetId, k: &Key) -> bool {
        self.key(cx, id, k)
    }
    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        self.paint(cx, id, dl);
    }
    fn semantics(&self, _cx: &Ui, _id: WidgetId) -> Option<Semantic> {
        Some(self.field.textbox_semantics("text area"))
    }

    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32, detail: i32) {
        self.goal_x = None;
        if let Some(t) = self.thumb_rect(cx, id) {
            if contains(t, x, y) {
                self.thumb_grab = Some(y - t.y);
                cx.invalidate_widget(id);
                return;
            }
        }
        let i = self.rune_at_point(cx, id, x, y);
        if detail >= 3 {
            let v = &self.field.value;
            let n = v.chars().count();
            let i = i.min(n);
            // paragraph (hard-newline) bounds around rune i
            let bi = crate::textfield::byte_of_rune(v, i);
            let bs = v[..bi].rfind('\n').map_or(0, |p| p + 1);
            let be = v[bi..].find('\n').map_or(v.len(), |p| bi + p);
            let s = v[..bs].chars().count();
            let e = s + v[bs..be].chars().count();
            self.select_line_or_word(cx, id, s, e);
        } else if detail == 2 {
            let n = self.field.value.chars().count();
            let (s, e) = self.field.word_range_at(i.min(n.saturating_sub(1)));
            self.select_line_or_word(cx, id, s, e);
        } else {
            self.select_line_or_word(cx, id, i, i);
        }
    }

    fn on_pointer_drag(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        if let Some(grab) = self.thumb_grab {
            if let Some(t) = self.thumb_rect(cx, id) {
                let b = cx.bounds(id);
                let rng = b.h - 8.0 - t.h;
                if rng > 0.0 {
                    let max_s = self.max_scroll(cx, id);
                    self.scroll_y = ((y - grab - (b.y + 4.0)) / rng * max_s).max(0.0).min(max_s);
                    cx.invalidate_widget(id);
                }
            }
            return;
        }
        self.goal_x = None;
        let i = self.rune_at_point(cx, id, x, y);
        if self.field.sel_start != self.field.anchor || self.field.sel_end != i {
            self.field.sel_start = self.field.anchor;
            self.field.sel_end = i;
            self.field.touch(cx);
            cx.invalidate_widget(id);
        }
    }

    fn on_pointer_up(&mut self, cx: &mut Ui, id: WidgetId, _x: f32, _y: f32) {
        if self.thumb_grab.take().is_some() {
            cx.invalidate_widget(id);
        }
    }

    fn is_scroll_target(&self) -> bool {
        true
    }
    /// Go `Scrollable`: content taller than the inner box. Needs the wrap cache,
    /// so this reads the last computed layout (refreshed every paint/layout).
    fn scrollable(&self, cx: &Ui, id: WidgetId) -> bool {
        let f = self.cache.lines.len().max(1);
        let (line_h, adv) = line_metrics(cx, &self.field.font_ro());
        line_h + (f - 1) as f32 * adv > cx.bounds(id).h - TA_PAD_Y * 2.0
    }
    fn scroll_by(&mut self, cx: &mut Ui, id: WidgetId, dy: f32) {
        let max_s = self.max_scroll(cx, id);
        let next = (self.scroll_y + dy).max(0.0).min(max_s);
        if next != self.scroll_y {
            self.scroll_y = next;
            cx.invalidate_widget(id);
        }
    }
    fn scroll_y(&self) -> f32 {
        self.scroll_y
    }

    fn blink_tick(&self, cx: &Ui, _id: WidgetId) -> Option<Duration> {
        self.field.caret_tick(cx)
    }
    fn note_tick(&mut self, cx: &mut Ui, id: WidgetId) {
        cx.mark_dirty(id);
    }
    fn on_window_active(&mut self, cx: &mut Ui, id: WidgetId, _active: bool) {
        self.field.touch(cx);
        cx.invalidate_widget(id);
    }
    fn text_input(&mut self) -> Option<&mut dyn TextInput> {
        Some(self)
    }
    fn text_input_ref(&self) -> Option<&dyn TextInput> {
        Some(self)
    }
}


impl TextInput for TextArea {
    fn value(&self) -> &str {
        &self.field.value
    }
    fn placeholder(&self) -> &str {
        &self.field.placeholder
    }
    fn selection(&self) -> (usize, usize) {
        (self.field.sel_start, self.field.sel_end)
    }
    fn multiline(&self) -> bool {
        true
    }
    fn sync_from_host(&mut self, cx: &mut Ui, id: WidgetId, value: &str, sel_start: usize, sel_end: usize, typed: bool) {
        TextArea::sync_from_host(self, cx, id, value, sel_start, sel_end, typed)
    }
    fn select_all(&mut self, cx: &mut Ui, id: WidgetId) {
        self.field.select_all(cx, id)
    }
    fn force_clear(&mut self, cx: &mut Ui, id: WidgetId) {
        TextArea::force_clear(self, cx, id)
    }
    fn on_tab(&mut self, cx: &mut Ui, _id: WidgetId, shift: bool) -> bool {
        self.field.tab(cx, shift)
    }
    fn nav_text(&self) -> bool {
        self.field.nav_keys
    }
    fn on_nav(&mut self, cx: &mut Ui, _id: WidgetId, dir: i32) -> bool {
        self.field.nav(cx, dir)
    }
    fn nav_dismiss(&mut self, cx: &mut Ui, _id: WidgetId) -> bool {
        self.field.dismiss(cx)
    }
}
