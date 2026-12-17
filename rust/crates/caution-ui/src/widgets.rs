//! Port of terminal/ui/widgets.go: Panel, Label, Button, Checkbox, PaintCheck and
//! the text-selection helpers shared with RichText. (`PaintFocusRing` lives in
//! widget.rs because Core paints the click ring.)
//!
//! Paint does not allocate in steady state: label display strings and wrapped
//! lines are cached as `Arc<str>` keyed on (text, font key, measure epoch, width).

use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use caution_gfx::{self as gfx, Color, Corners, DisplayList, Font, FontOpts, RectOpts};
use caution_text::{self as text, Line};

use crate::run::Run;

use crate::icons::paint_icon;
use crate::metrics::metrics;
use crate::semantics::{Role, Semantic};
use crate::textfield::{is_word_rune, nearest_boundary, rune_boundary_xs, word_range_at_byte};
use crate::theme::{color, TokenRef, T};
use crate::ui::Ui;
use crate::widget::{contains, paint_focus_ring, Callback, Size, Widget, WidgetId};

// ---------------------------------------------------------------------------
// small helpers

#[inline]
pub fn ceil32(v: f32) -> f32 {
    v.ceil()
}

#[inline]
pub fn abs32(v: f32) -> f32 {
    v.abs()
}

#[inline]
pub fn radius_or(over: Option<f32>, def: f32) -> f32 {
    over.unwrap_or(def)
}

#[inline]
fn arc_str_eq(a: &Arc<str>, b: &Arc<str>) -> bool {
    Arc::ptr_eq(a, b) || **a == **b
}

/// A colour that is either a live theme token (Go: a `*gfx.Color` pointing into
/// the theme map, so theme changes show through) or a fixed value.
#[derive(Clone, Debug, PartialEq)]
pub enum ColorRef {
    Token(TokenRef),
    Fixed(Color),
}

impl ColorRef {
    pub const INK: ColorRef = ColorRef::Token(TokenRef::Builtin(T::Ink));

    #[inline]
    pub fn get(&self) -> Color {
        match self {
            ColorRef::Token(TokenRef::Builtin(t)) => color(*t),
            ColorRef::Token(t) => t.get().unwrap_or_default(),
            ColorRef::Fixed(c) => *c,
        }
    }
}

impl Default for ColorRef {
    fn default() -> Self {
        ColorRef::INK
    }
}

impl From<Color> for ColorRef {
    fn from(c: Color) -> Self {
        ColorRef::Fixed(c)
    }
}

impl From<T> for ColorRef {
    fn from(t: T) -> Self {
        ColorRef::Token(TokenRef::Builtin(t))
    }
}

/// Go `lineMetrics`: line height and line advance (25% leading, rounded).
pub(crate) fn line_metrics(cx: &Ui, f: &Font) -> (f32, f32) {
    let m = cx.measure(f, "Mg");
    let line_h = m.ascent + m.descent;
    (line_h, line_h + (line_h * 0.25 + 0.5) as i32 as f32)
}

/// Go `wrappedHeight`.
pub(crate) fn wrapped_height(cx: &Ui, f: &Font, lines: usize) -> f32 {
    let (line_h, adv) = line_metrics(cx, f);
    ceil32(line_h + (lines.max(1) - 1) as f32 * adv)
}

/// Go `wordRanges`: byte ranges between the points where text.WrapRanges can break.
pub(crate) fn word_ranges(s: &str, out: &mut Vec<(usize, usize)>) {
    out.clear();
    let b = s.as_bytes();
    let mut start: Option<usize> = None;
    for i in 0..=b.len() {
        if i == b.len() || b[i] == b' ' || b[i] == b'\n' {
            if let Some(st) = start.take() {
                out.push((st, i));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
}

/// Go `paintSelectionBand`: one line's slice of a byte-range selection.
pub(crate) fn paint_selection_band(
    dl: &mut DisplayList,
    s: usize,
    e: usize,
    ln: Line,
    mut x_at: impl FnMut(usize) -> f32,
    x: f32,
    y: f32,
    line_h: f32,
) {
    let a = s.max(ln.start);
    let b = e.min(ln.end);
    if b > a || (ln.start == ln.end && s <= ln.start && e > ln.end) {
        let x0 = x_at(ln.start.max(a));
        let x1 = if b > a { x_at(b) } else { x0 + 4.0 };
        dl.fill(
            gfx::r(x + x0 - 1.0, y - 1.0, x1 - x0 + 2.0, line_h + 2.0),
            gfx::with_alpha(color(T::Accent), 0.35),
            gfx::corner_radius(2.0),
        );
    }
}

/// Go `pressSelection`: click / double-click word / triple-click all, in bytes.
pub(crate) fn press_selection(cx: &mut Ui, id: WidgetId, text: &str, bo: usize, detail: i32) {
    if detail >= 3 {
        cx.set_selection(id, 0, text.len() as i32);
    } else if detail == 2 {
        let (s, e) = word_range_at_byte(text, bo);
        cx.set_selection(id, s as i32, e as i32);
    } else {
        cx.set_selection(id, bo as i32, bo as i32);
    }
}

/// Selection for `id` as an ordered (start, end), clamped at 0.
pub(crate) fn ordered_selection(cx: &Ui, id: WidgetId) -> Option<(usize, usize)> {
    cx.selection_for(id).map(|t| (t.start.min(t.end).max(0) as usize, t.start.max(t.end).max(0) as usize))
}

// ---------------------------------------------------------------------------
// Panel

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shadow {
    pub blur: f32,
    pub color: Color,
    pub dx: f32,
    pub dy: f32,
}

#[derive(Clone, Debug)]
pub struct Panel {
    pub bg: Option<ColorRef>,
    pub border_color: Option<ColorRef>,
    pub border_width: f32,
    pub radius: Corners,
    pub drop_shadow: Option<Shadow>,
}

impl Default for Panel {
    fn default() -> Self {
        Panel { bg: None, border_color: None, border_width: 1.0, radius: Corners::default(), drop_shadow: None }
    }
}

impl Panel {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Widget for Panel {
    fn has_custom_intrinsic_size(&self) -> bool {
        false
    }
    fn may_wrap(&self) -> bool {
        false
    }
    fn has_custom_layout(&self) -> bool {
        false
    }
    fn has_paint_overlay(&self) -> bool {
        false
    }

    fn clip_radius(&self, _cx: &Ui, _id: WidgetId) -> f32 {
        let r = self.radius;
        r.tl.min(r.tr).min(r.br).min(r.bl)
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let b = cx.bounds(id);
        if let Some(s) = self.drop_shadow {
            dl.shadow(b, s.color, s.blur, self.radius, s.dx, s.dy);
        }
        if self.bg.is_some() || self.border_color.is_some() {
            let fill = self.bg.as_ref().map_or(gfx::TRANSPARENT, ColorRef::get);
            let border = self.border_color.as_ref().map(ColorRef::get);
            let bw = if border.is_some() { self.border_width } else { 0.0 };
            dl.rect(b, fill, RectOpts { radius: self.radius, border_width: bw, border_color: border });
        }
    }
}

// ---------------------------------------------------------------------------
// Label

#[derive(Clone, Debug, Default)]
struct LabelSize {
    text: Arc<str>,
    font_key: Arc<str>,
    epoch: i32,
    raw_width: f32,
    size: Size,
}

#[derive(Clone, Debug, Default)]
struct LabelFit {
    text: Arc<str>,
    font_key: Arc<str>,
    epoch: i32,
    w: f32,
    display: Arc<str>,
}

#[derive(Clone, Debug, Default)]
struct LabelLines {
    text: Arc<str>,
    font_key: Arc<str>,
    epoch: i32,
    w: f32,
    lines: Vec<Line>,
    texts: Vec<Arc<str>>,
}

pub struct Label {
    pub text: Arc<str>,
    pub font: Font,
    pub color: ColorRef,
    pub selectable: bool,
    pub wrap: bool,

    last_fit: Option<LabelFit>,
    last_lines: Option<LabelLines>,
    last_size: Option<LabelSize>,
    xs: Vec<f32>,
    words: Vec<(usize, usize)>,
}

impl Label {
    pub fn new(text: impl Into<Arc<str>>, font: Font, color: Option<ColorRef>) -> Self {
        Label {
            text: text.into(),
            font,
            color: color.unwrap_or_default(),
            selectable: false,
            wrap: false,
            last_fit: None,
            last_lines: None,
            last_size: None,
            xs: Vec::new(),
            words: Vec::new(),
        }
    }

    #[inline]
    fn measure_size(&mut self, cx: &Ui) -> (f32, Size) {
        let epoch = cx.measure_epoch();
        if let Some(c) = &self.last_size {
            if arc_str_eq(&c.text, &self.text) && arc_str_eq(&c.font_key, &self.font.key) && c.epoch == epoch {
                return (c.raw_width, c.size);
            }
        }
        let r = cx.measure(&self.font, &self.text);
        let raw_width = r.width;
        let size = Size { w: ceil32(raw_width), h: ceil32(r.ascent + r.descent) };
        self.last_size = Some(LabelSize {
            text: self.text.clone(),
            font_key: self.font.key.clone(),
            epoch,
            raw_width,
            size,
        });
        (raw_width, size)
    }

    /// The text elided with "…" to the current width (Go displayText).
    pub(crate) fn display_text(&mut self, cx: &Ui, id: WidgetId) -> Arc<str> {
        self.display_text_for(cx, cx.bounds(id).w)
    }

    #[inline]
    fn display_text_for(&mut self, cx: &Ui, avail: f32) -> Arc<str> {
        if avail <= 0.0 || self.measure_size(cx).0 <= avail {
            return self.text.clone();
        }
        let epoch = cx.measure_epoch();
        if let Some(f) = &self.last_fit {
            if arc_str_eq(&f.text, &self.text)
                && arc_str_eq(&f.font_key, &self.font.key)
                && f.epoch == epoch
                && abs32(f.w - avail) < 0.5
            {
                return f.display.clone();
            }
        }
        let display: Arc<str> = Arc::from(self.fit(cx, avail));
        self.last_fit = Some(LabelFit {
            text: self.text.clone(),
            font_key: self.font.key.clone(),
            epoch,
            w: avail,
            display: display.clone(),
        });
        display
    }

    /// Longest rune prefix + "…" that fits `avail` (binary search, as in Go).
    fn fit(&self, cx: &Ui, avail: f32) -> String {
        let ends: Vec<usize> = self.text.char_indices().map(|(b, _)| b).chain(std::iter::once(self.text.len())).collect();
        let (mut lo, mut hi) = (0usize, ends.len() - 1);
        let mut buf = String::with_capacity(self.text.len() + 3);
        while lo < hi {
            let mid = (lo + hi + 1) >> 1;
            buf.clear();
            buf.push_str(&self.text[..ends[mid]]);
            buf.push('…');
            if cx.measure(&self.font, &buf).width <= avail {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        buf.clear();
        buf.push_str(&self.text[..ends[lo]]);
        buf.push('…');
        buf
    }

    /// display_text without touching the cache (for `&self` queries).
    fn display_text_ro(&self, cx: &Ui, id: WidgetId) -> Arc<str> {
        let avail = cx.bounds(id).w;
        if avail <= 0.0 {
            return self.text.clone();
        }
        let epoch = cx.measure_epoch();
        let raw_w = match &self.last_size {
            Some(c) if arc_str_eq(&c.text, &self.text) && arc_str_eq(&c.font_key, &self.font.key) && c.epoch == epoch => {
                c.raw_width
            }
            _ => cx.measure(&self.font, &self.text).width,
        };
        if raw_w <= avail {
            return self.text.clone();
        }
        if let Some(f) = &self.last_fit {
            if arc_str_eq(&f.text, &self.text)
                && arc_str_eq(&f.font_key, &self.font.key)
                && f.epoch == epoch
                && abs32(f.w - avail) < 0.5
            {
                return f.display.clone();
            }
        }
        Arc::from(self.fit(cx, avail))
    }

    fn run(&mut self, cx: &Ui, id: WidgetId) -> Arc<Run> {
        let d = self.display_text(cx, id);
        cx.measure(&self.font, &d)
    }

    /// Wrapped lines for width `w` (cached).
    fn wrapped_lines(&mut self, cx: &Ui, w: f32) -> &LabelLines {
        let epoch = cx.measure_epoch();
        let hit = self.last_lines.as_ref().is_some_and(|c| {
            arc_str_eq(&c.text, &self.text) && arc_str_eq(&c.font_key, &self.font.key) && c.epoch == epoch && abs32(c.w - w) < 0.5
        });
        if !hit {
            let f = &self.font;
            let lines = text::wrap(&mut |s: &str| cx.measure(f, s).width, &self.text, w.max(1.0));
            let texts = lines.iter().map(|l| Arc::from(&self.text[l.start..l.end])).collect();
            self.last_lines = Some(LabelLines { text: self.text.clone(), font_key: self.font.key.clone(), epoch, w, lines, texts });
        }
        self.last_lines.as_ref().unwrap()
    }

    fn byte_at_point(&mut self, cx: &Ui, id: WidgetId, x: f32, y: f32) -> usize {
        let b = cx.bounds(id);
        let n = self.wrapped_lines(cx, b.w).lines.len();
        if n == 0 {
            return 0;
        }
        let (_, adv) = line_metrics(cx, &self.font);
        let li = (((y - b.y) / adv) as i32).clamp(0, n as i32 - 1) as usize;
        let ln = self.wrapped_lines(cx, b.w).lines[li];
        let line_text = &self.text[ln.start..ln.end];
        let run = cx.measure(&self.font, line_text);
        rune_boundary_xs(&run, line_text.chars().count(), &mut self.xs);
        let best = nearest_boundary(&self.xs, x - b.x);
        ln.start + line_text.char_indices().nth(best).map_or(line_text.len(), |(o, _)| o)
    }

    fn paint_wrapped(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let b = cx.bounds(id);
        let (line_h, adv) = line_metrics(cx, &self.font);
        let sel = ordered_selection(cx, id);
        let ink = self.color.get();
        let n = self.wrapped_lines(cx, b.w).lines.len();
        for i in 0..n {
            let (ln, t) = {
                let c = self.last_lines.as_ref().unwrap();
                (c.lines[i], c.texts[i].clone())
            };
            let y = b.y + i as f32 * adv;
            if let Some((s, e)) = sel {
                if e > s {
                    let font = self.font.clone();
                    let xs = &mut self.xs;
                    paint_selection_band(
                        dl,
                        s,
                        e,
                        ln,
                        |bo| x_in_line_with(cx, &font, xs, &t, bo - ln.start),
                        b.x,
                        y,
                        line_h,
                    );
                }
            }
            dl.text(t, b.x, y, self.font.clone(), ink);
        }
    }

    fn boundary_x(run: &Run, i: usize) -> f32 {
        run.glyphs.get(i).map_or(run.width, |g| g.x)
    }

    /// Nearest glyph boundary to window x (Go BoundaryAt).
    pub fn boundary_at(&mut self, cx: &Ui, id: WidgetId, abs_x: f32) -> usize {
        let local = abs_x - cx.bounds(id).x;
        let run = self.run(cx, id);
        let (mut best, mut best_d) = (0, f32::INFINITY);
        for i in 0..=run.glyphs.len() {
            let d = abs32(local - Self::boundary_x(&run, i));
            if d < best_d {
                best_d = d;
                best = i;
            }
        }
        best
    }

    fn word_range_at(&mut self, cx: &Ui, id: WidgetId, boundary: usize) -> (usize, usize) {
        let run = self.run(cx, id);
        let n = run.glyphs.len();
        if n == 0 {
            return (0, 0);
        }
        let disp = self.display_text(cx, id);
        let runes: Vec<char> = disp.chars().collect();
        let at = |i: usize| runes.get(run.glyphs[i].cluster as usize).copied().unwrap_or(' ');
        let i = boundary.min(n - 1);
        let target = is_word_rune(at(i));
        let (mut s, mut e) = (i, i + 1);
        while s > 0 && is_word_rune(at(s - 1)) == target {
            s -= 1;
        }
        while e < n && is_word_rune(at(e)) == target {
            e += 1;
        }
        (s, e)
    }

    /// Go GlyphText: selected text for glyph (single-line) or byte (wrap) indices.
    pub fn glyph_text_of(&self, cx: &Ui, id: WidgetId, start: i32, end: i32) -> String {
        let (s, e) = (start.min(end).max(0) as usize, start.max(end).max(0) as usize);
        if self.wrap {
            let n = self.text.len();
            let (s, e) = (floor_boundary(&self.text, s.min(n)), floor_boundary(&self.text, e.min(n)));
            return self.text[s..e].to_string();
        }
        let disp = self.display_text_ro(cx, id);
        let run = cx.measure(&self.font, &disp);
        if s >= e || run.glyphs.is_empty() {
            return String::new();
        }
        let runes: Vec<char> = disp.chars().collect();
        let mut from = run.glyphs[s.min(run.glyphs.len() - 1)].cluster as usize;
        let mut to = if e < run.glyphs.len() { run.glyphs[e].cluster as usize } else { runes.len() };
        if from > to {
            std::mem::swap(&mut from, &mut to);
        }
        runes[from.min(runes.len())..to.min(runes.len())].iter().collect()
    }
}

impl Label {
    /// Go MinContentWidth (grid.go probes it): widest unbreakable word.
    pub fn min_content_width(&mut self, cx: &mut Ui, id: WidgetId) -> Option<f32> {
        <Self as Widget>::min_content_width(self, cx, id)
    }
}

fn x_in_line_with(cx: &Ui, font: &Font, xs: &mut Vec<f32>, line_text: &str, bo: usize) -> f32 {
    let run = cx.measure(font, line_text);
    let bo = bo.min(line_text.len());
    let ri = line_text[..floor_boundary(line_text, bo)].chars().count();
    rune_boundary_xs(&run, line_text.chars().count(), xs);
    xs[ri.min(xs.len() - 1)]
}

/// Largest char boundary <= i.
#[inline]
pub(crate) fn floor_boundary(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

impl Widget for Label {
    fn has_custom_layout(&self) -> bool {
        false
    }
    fn has_paint_overlay(&self) -> bool {
        false
    }

    fn intrinsic_size(&mut self, cx: &mut Ui, _id: WidgetId) -> Size {
        self.measure_size(cx).1
    }

    fn height_for_width(&mut self, cx: &mut Ui, _id: WidgetId, w: f32) -> Option<f32> {
        if !self.wrap {
            return None;
        }
        let n = self.wrapped_lines(cx, w).lines.len();
        Some(wrapped_height(cx, &self.font, n))
    }

    fn min_content_width(&mut self, cx: &mut Ui, _id: WidgetId) -> Option<f32> {
        if !self.wrap {
            return None;
        }
        word_ranges(&self.text, &mut self.words);
        let mut w: f32 = 0.0;
        for &(a, b) in &self.words {
            w = w.max(cx.measure(&self.font, &self.text[a..b]).width);
        }
        Some(ceil32(w))
    }

    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        self.selectable
    }

    fn cursor(&self, _cx: &Ui, _id: WidgetId) -> &'static str {
        if self.selectable {
            "text"
        } else {
            ""
        }
    }

    fn semantics(&self, _cx: &Ui, _id: WidgetId) -> Option<Semantic> {
        if self.text.is_empty() {
            return None;
        }
        Some(Semantic { role: Role::Text, label: self.text.to_string(), ..Default::default() })
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        if self.wrap {
            self.paint_wrapped(cx, id, dl);
            return;
        }
        let b = cx.bounds(id);
        if let Some((s, e)) = ordered_selection(cx, id) {
            let run = self.run(cx, id);
            if e > s {
                let x0 = Self::boundary_x(&run, s);
                let x1 = Self::boundary_x(&run, e);
                dl.fill(
                    gfx::r(b.x + x0 - 1.0, b.y - 1.0, x1 - x0 + 2.0, run.ascent + run.descent + 2.0),
                    gfx::with_alpha(color(T::Accent), 0.35),
                    gfx::corner_radius(2.0),
                );
            }
        }
        let d = self.display_text_for(cx, b.w);
        dl.text(d, b.x, b.y, self.font.clone(), self.color.get());
    }

    fn glyph_text(&self, cx: &Ui, id: WidgetId, start: i32, end: i32) -> Option<String> {
        Some(self.glyph_text_of(cx, id, start, end))
    }

    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32, detail: i32) {
        if !self.selectable {
            return;
        }
        if self.wrap {
            let bo = self.byte_at_point(cx, id, x, y);
            let t = self.text.clone();
            press_selection(cx, id, &t, bo, detail);
            return;
        }
        if detail >= 3 {
            let n = self.run(cx, id).glyphs.len();
            cx.set_selection(id, 0, n as i32);
        } else if detail == 2 {
            let at = self.boundary_at(cx, id, x);
            let (s, e) = self.word_range_at(cx, id, at);
            cx.set_selection(id, s as i32, e as i32);
        } else {
            let i = self.boundary_at(cx, id, x) as i32;
            cx.set_selection(id, i, i);
        }
    }

    fn on_pointer_drag(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        if !self.selectable {
            return;
        }
        let end = if self.wrap { self.byte_at_point(cx, id, x, y) } else { self.boundary_at(cx, id, x) };
        cx.move_selection_end(id, end as i32);
    }
}

// ---------------------------------------------------------------------------
// Button

pub static BTN_FONT: LazyLock<Font> = LazyLock::new(|| gfx::new_font(13.0, FontOpts { weight: 600, ..Default::default() }));

#[derive(Default)]
pub struct Button {
    pub label: Arc<str>,
    pub primary: bool,
    pub default: bool,
    pub radius: Option<f32>,
    pub icon: String,
    pub color: Option<ColorRef>,
    pub on_click: Option<Callback>,

    hovered: bool,
    pressed: bool,
    last_metrics: (f32, f32, f32),
    last_label: Arc<str>,
    last_epoch: i32,
    sized: bool,
}

impl Button {
    pub fn new(label: impl Into<Arc<str>>) -> Self {
        Button { label: label.into(), ..Default::default() }
    }

    #[inline]
    fn measure_label(&mut self, cx: &Ui) -> (f32, f32, f32) {
        let epoch = cx.measure_epoch();
        if self.sized && arc_str_eq(&self.last_label, &self.label) && self.last_epoch == epoch {
            return self.last_metrics;
        }
        let r = cx.measure(&BTN_FONT, &self.label);
        let mm = (r.width, r.ascent, r.descent);
        self.last_metrics = mm;
        self.last_label = self.label.clone();
        self.last_epoch = epoch;
        self.sized = true;
        mm
    }
}

impl Widget for Button {
    fn may_wrap(&self) -> bool {
        false
    }
    fn has_custom_layout(&self) -> bool {
        false
    }
    fn has_paint_overlay(&self) -> bool {
        false
    }

    fn intrinsic_size(&mut self, cx: &mut Ui, _id: WidgetId) -> Size {
        let m = metrics();
        if !self.icon.is_empty() {
            return Size { w: m.control_height, h: m.control_height };
        }
        let (w, _, _) = self.measure_label(cx);
        Size { w: ceil32(w) + m.control_pad_x * 2.0, h: m.control_height }
    }

    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }

    fn focusable(&self, cx: &Ui, id: WidgetId) -> bool {
        !cx.core(id).is_some_and(|c| c.disabled)
    }

    fn on_key(&mut self, cx: &mut Ui, id: WidgetId, k: &crate::widget::Key) -> bool {
        if k.name == " " || k.name == "Enter" {
            self.activate(cx, id);
            return true;
        }
        false
    }

    fn activate(&mut self, cx: &mut Ui, id: WidgetId) {
        cx.widget_sound(id, "press");
        if let Some(f) = self.on_click.clone() {
            f(cx);
        }
    }

    fn semantics(&self, _cx: &Ui, _id: WidgetId) -> Option<Semantic> {
        Some(Semantic { role: Role::Button, label: self.label.to_string(), ..Default::default() })
    }

    fn is_button(&self) -> bool {
        true
    }

    fn is_default_button(&self) -> bool {
        self.default
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let r = cx.bounds(id);
        let m = metrics();
        let rad = radius_or(self.radius, m.radius_control);
        if cx.show_focus_ring(id) {
            paint_focus_ring(dl, r, rad);
        }
        let (bg, border) = if self.primary {
            let accent = color(T::Accent);
            let bg = if self.pressed {
                gfx::mix(accent, gfx::BLACK, 0.18)
            } else if self.hovered {
                gfx::mix(accent, gfx::WHITE, 0.1)
            } else {
                accent
            };
            dl.shadow(r, gfx::with_alpha(accent, 0.35), 10.0, gfx::corner_radius(rad), 0.0, 3.0);
            (bg, None)
        } else {
            let control = color(T::Control);
            let bg = if self.pressed {
                gfx::mix(control, gfx::BLACK, 0.2)
            } else if self.hovered {
                gfx::mix(control, gfx::WHITE, 0.06)
            } else {
                control
            };
            (bg, Some(color(T::ControlEdge)))
        };
        let bw = if border.is_some() { m.border_width } else { 0.0 };
        dl.rect(r, bg, RectOpts { radius: gfx::corner_radius(rad), border_width: bw, border_color: border });
        let mut ink = if self.primary { gfx::WHITE } else { color(T::Ink) };
        if let Some(c) = &self.color {
            ink = c.get();
        }
        if !self.icon.is_empty() {
            paint_icon(dl, &self.icon, r, ink);
            return;
        }
        let (mw, masc, mdesc) = self.measure_label(cx);
        dl.text(
            self.label.clone(),
            r.x + (r.w - mw) / 2.0,
            r.y + (r.h - (masc + mdesc)) / 2.0,
            BTN_FONT.clone(),
            ink,
        );
    }

    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, _x: f32, _y: f32, _detail: i32) {
        self.pressed = true;
        cx.invalidate_widget(id);
    }

    fn on_pointer_up(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        self.pressed = false;
        cx.invalidate_widget(id);
        if contains(cx.bounds(id), x, y) {
            self.activate(cx, id);
        }
    }

    fn on_hover_change(&mut self, cx: &mut Ui, id: WidgetId, hovered: bool) {
        self.hovered = hovered;
        cx.invalidate_widget(id);
    }
}

// ---------------------------------------------------------------------------
// Checkbox

pub static CB_FONT: LazyLock<Font> = LazyLock::new(|| gfx::new_font(13.0, FontOpts::default()));

#[derive(Default)]
pub struct Checkbox {
    pub label: Arc<str>,
    pub checked: bool,
    pub on_toggle: Option<Rc<dyn Fn(&mut Ui, bool)>>,
    hovered: bool,
}

impl Checkbox {
    pub fn new(label: impl Into<Arc<str>>) -> Self {
        Checkbox { label: label.into(), ..Default::default() }
    }
}

impl Widget for Checkbox {
    fn may_wrap(&self) -> bool {
        false
    }
    fn has_custom_layout(&self) -> bool {
        false
    }
    fn has_paint_overlay(&self) -> bool {
        false
    }

    fn intrinsic_size(&mut self, cx: &mut Ui, _id: WidgetId) -> Size {
        let m = cx.measure(&CB_FONT, &self.label);
        let mt = metrics();
        let bx = mt.checkbox_size;
        Size { w: bx + mt.space_gap + ceil32(m.width), h: bx.max(ceil32(m.ascent + m.descent)) }
    }

    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }

    fn focusable(&self, cx: &Ui, id: WidgetId) -> bool {
        !cx.core(id).is_some_and(|c| c.disabled)
    }

    fn on_key(&mut self, cx: &mut Ui, id: WidgetId, k: &crate::widget::Key) -> bool {
        if k.name == " " {
            self.activate(cx, id);
            return true;
        }
        false
    }

    fn activate(&mut self, cx: &mut Ui, id: WidgetId) {
        self.checked = !self.checked;
        cx.widget_sound(id, "toggle");
        if let Some(f) = self.on_toggle.clone() {
            f(cx, self.checked);
        }
        cx.invalidate_widget(id);
    }

    fn semantics(&self, _cx: &Ui, _id: WidgetId) -> Option<Semantic> {
        Some(Semantic { role: Role::Checkbox, label: self.label.to_string(), checked: self.checked, ..Default::default() })
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let b = cx.bounds(id);
        let mt = metrics();
        let cb = mt.checkbox_size;
        let box_y = b.y + (b.h - cb) / 2.0;
        let bx = gfx::r(b.x, box_y, cb, cb);
        if cx.show_focus_ring(id) {
            paint_focus_ring(dl, bx, mt.checkbox_radius());
        }
        if self.checked {
            let mut fill = color(T::Accent);
            if self.hovered {
                fill = gfx::mix(fill, gfx::WHITE, 0.1);
            }
            dl.fill(bx, fill, gfx::corner_radius(mt.checkbox_radius()));
            paint_check(dl, b.x + cb / 2.0, box_y + cb / 2.0, gfx::WHITE);
        } else {
            let mut edge = color(T::ControlEdge);
            if self.hovered {
                edge = gfx::mix(edge, gfx::WHITE, 0.25);
            }
            dl.rect(
                bx,
                color(T::PanelInset),
                RectOpts { radius: gfx::corner_radius(mt.checkbox_radius()), border_width: mt.border_width * 1.5, border_color: Some(edge) },
            );
        }
        let m = cx.measure(&CB_FONT, &self.label);
        let ink = if self.checked { color(T::Ink) } else { color(T::InkDim) };
        dl.text(self.label.clone(), b.x + cb + mt.space_gap, b.y + (b.h - (m.ascent + m.descent)) / 2.0, CB_FONT.clone(), ink);
    }

    fn on_pointer_up(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        if contains(cx.bounds(id), x, y) {
            self.activate(cx, id);
        }
    }

    fn on_hover_change(&mut self, cx: &mut Ui, id: WidgetId, hovered: bool) {
        self.hovered = hovered;
        cx.invalidate_widget(id);
    }
}

/// Go `PaintCheck`: an 8px pixel-stepped check mark centred on (cx, cy).
pub fn paint_check(dl: &mut DisplayList, cx: f32, cy: f32, c: Color) {
    let (cx, cy) = (cx.floor(), cy.floor());
    for i in 0..8 {
        let fi = i as f32;
        let y = if i > 2 { cy + 3.0 - fi } else { cy - 1.0 + fi };
        dl.fill(gfx::r(cx - 4.0 + fi, y, 1.0, 3.0), c, Corners::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use crate::widget::Key;
    use std::cell::RefCell;

    fn label_font() -> Font {
        gfx::new_font(13.0, FontOpts::default())
    }

    fn mounted<W: Widget>(u: &mut Ui, w: W, r: gfx::Rect) -> WidgetId {
        let root = u.create(Panel::new());
        let id = u.create(w);
        u.core_mut(id).unwrap().frame = Some(r);
        u.add(root, id);
        u.set_root(root);
        u.build_frame(800.0, 600.0);
        id
    }

    fn played(u: &mut Ui) -> Rc<RefCell<Vec<String>>> {
        let p: Rc<RefCell<Vec<String>>> = Rc::default();
        let p2 = p.clone();
        for t in ["press", "toggle", "type", "select"] {
            u.sounds.insert(t.into(), format!("/{t}.wav"));
        }
        u.play_sound = Some(Box::new(move |s| p2.borrow_mut().push(s.into())));
        p
    }

    #[test]
    fn label_elides_to_width() {
        let mut u = fake_ui();
        let l = mounted(&mut u, Label::new("hello world", label_font(), None), gfx::r(0.0, 0.0, 50.0, 13.0));
        let cmds = frame(&mut u);
        // 50px: 6 runes + "…" = 49
        assert_eq!(text_at(&cmds, "hello …"), Some((0.0, 0.0)));
        let size = u.with_widget(l, |w, cx| w.intrinsic_size(cx, l)).unwrap();
        assert_eq!((size.w, size.h), (77.0, 13.0));
    }

    #[test]
    fn label_selection_single_line() {
        let mut u = fake_ui();
        let mut lab = Label::new("foo bar", label_font(), None);
        lab.selectable = true;
        let l = mounted(&mut u, lab, gfx::r(0.0, 0.0, 200.0, 13.0));
        drag(&mut u, (8.0, 5.0), (40.0, 5.0));
        assert_eq!(selected_text(&u), "oo ba");
        click(&mut u, 30.0, 5.0);
        click(&mut u, 30.0, 5.0);
        assert_eq!(selected_text(&u), "bar");
        assert_eq!(u.with_widget(l, |w, cx| w.cursor(cx, l)).unwrap(), "text");
    }

    #[test]
    fn label_wrapped_selection_and_height() {
        let mut u = fake_ui();
        let mut lab = Label::new("foo bar baz", label_font(), None);
        lab.selectable = true;
        lab.wrap = true;
        let l = mounted(&mut u, lab, gfx::r(0.0, 0.0, 50.0, 100.0));
        let h = u.with_widget(l, |w, cx| w.height_for_width(cx, l, 50.0)).flatten();
        assert_eq!(h, Some(29.0));
        let mcw = u.with::<Label, _>(l, |t, cx| t.min_content_width(cx, l)).flatten();
        assert_eq!(mcw, Some(21.0));
        drag(&mut u, (7.0, 5.0), (14.0, 20.0));
        assert_eq!(selected_text(&u), "oo bar ba");
        let cmds = frame(&mut u);
        assert_eq!(painted_text(&cmds).iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), vec!["foo bar", "baz"]);
    }

    #[test]
    fn button_activation_and_sounds() {
        let mut u = fake_ui();
        let p = played(&mut u);
        let n = Rc::new(RefCell::new(0));
        let n2 = n.clone();
        let mut b = Button::new("Go");
        b.on_click = Some(Rc::new(move |_| *n2.borrow_mut() += 1));
        let id = mounted(&mut u, b, gfx::r(0.0, 0.0, 80.0, 32.0));
        click(&mut u, 10.0, 10.0);
        u.with_widget(id, |w, cx| {
            w.on_pointer_down(cx, id, 10.0, 10.0, 1);
            w.on_pointer_up(cx, id, 300.0, 300.0); // released outside: no click
        });
        u.focus_widget(id);
        key(&mut u, " ");
        assert_eq!(*n.borrow(), 2);
        assert_eq!(*p.borrow(), vec!["/press.wav", "/press.wav"]);
        let size = u.with_widget(id, |w, cx| w.intrinsic_size(cx, id)).unwrap();
        assert_eq!((size.w, size.h), (14.0 + 32.0, 32.0));
    }

    #[test]
    fn checkbox_toggles() {
        let mut u = fake_ui();
        let p = played(&mut u);
        let got: Rc<RefCell<Vec<bool>>> = Rc::default();
        let g2 = got.clone();
        let mut c = Checkbox::new("opt");
        c.on_toggle = Some(Rc::new(move |_, on| g2.borrow_mut().push(on)));
        let id = mounted(&mut u, c, gfx::r(0.0, 0.0, 100.0, 18.0));
        click(&mut u, 5.0, 5.0);
        u.focus_widget(id);
        key_with(&mut u, Key::named(" "));
        assert_eq!(*got.borrow(), vec![true, false]);
        assert_eq!(*p.borrow(), vec!["/toggle.wav", "/toggle.wav"]);
        let s = u.with_widget(id, |w, cx| w.semantics(cx, id)).flatten().unwrap();
        assert_eq!((s.label.as_str(), s.checked), ("opt", false));
    }

    #[test]
    fn panel_paints_bg_border_shadow() {
        let mut u = fake_ui();
        let p = Panel {
            bg: Some(T::Panel.into()),
            border_color: Some(T::Edge.into()),
            radius: gfx::corner_radius(4.0),
            drop_shadow: Some(Shadow { blur: 8.0, color: gfx::BLACK, dx: 0.0, dy: 2.0 }),
            ..Default::default()
        };
        let id = mounted(&mut u, p, gfx::r(0.0, 0.0, 40.0, 40.0));
        let mut dl = DisplayList::new();
        u.with_widget(id, |w, cx| w.paint_self(cx, id, &mut dl));
        assert_eq!(count(&dl.cmds, gfx::CmdKind::Shadow), 1);
        let r = dl.cmds.iter().find(|c| c.kind == gfx::CmdKind::Rect).unwrap();
        assert_eq!((r.color, r.border, r.border_width), (color(T::Panel), color(T::Edge), 1.0));
    }

    #[test]
    fn word_ranges_split_on_space_and_newline() {
        let mut v = vec![];
        word_ranges("foo bar\nbaz  q", &mut v);
        assert_eq!(v, vec![(0, 3), (4, 7), (8, 11), (13, 14)]);
    }

    #[test]
    fn check_mark_pixels() {
        let mut dl = DisplayList::new();
        paint_check(&mut dl, 10.5, 10.5, gfx::WHITE);
        let ys: Vec<f32> = dl.cmds.iter().map(|c| c.rect.y).collect();
        assert_eq!(ys, vec![9.0, 10.0, 11.0, 10.0, 9.0, 8.0, 7.0, 6.0]);
        assert_eq!(dl.cmds[0].rect.x, 6.0);
    }
}
