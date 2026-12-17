//! Port of terminal/ui/richtext.go: styled spans laid out as one wrapped text,
//! with per-span fonts (baseline-aligned), tab stops, backgrounds, underlines,
//! clickable/tipped spans, click-through, single-line elision and selection.
//!
//! Layout (lines + fragments, each fragment holding its `Arc<str>`) is cached by
//! (rev, font key, measure epoch, width, single-line) and rebuilt in place, so
//! steady-state paint does not allocate.

use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use caution_gfx::{self as gfx, DisplayList, Font, FontOpts};
use caution_text::{self as text, Line, TAB_SIZE};

use crate::metrics::metrics;
use crate::semantics::{Role, Semantic};
use crate::textfield::{nearest_boundary, rune_boundary_xs};
use crate::ui::Ui;
use crate::widget::{hit_test_default, Size, Widget, WidgetId};
use crate::widgets::{abs32, ceil32, floor_boundary, line_metrics, ordered_selection, paint_selection_band, press_selection, word_ranges, wrapped_height, ColorRef};

/// Padding of a span background beyond its glyphs.
const SPAN_BG_PAD: f32 = 3.0;

static ELLIPSIS: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("…"));

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
    /// Font family override ("" = the RichText's family).
    pub font: String,
    pub color: Option<ColorRef>,
    pub bg: Option<ColorRef>,
    pub action: String,
    pub underline: bool,
    pub tip: String,
}

#[derive(Clone, Debug, Default)]
struct Fragment {
    span: usize,
    start: usize,
    x: f32,
    w: f32,
    tab: bool,
    text: Arc<str>,
}

#[derive(Clone, Copy, Debug, Default)]
struct RichLine {
    line: Line,
    /// fragment index range into `RichLayout::frags`
    f0: usize,
    f1: usize,
}

#[derive(Default)]
struct RichLayout {
    valid: bool,
    rev: u64,
    epoch: i32,
    font_key: Arc<str>,
    w: f32,
    single_line: bool,
    elided: bool,
    lines: Vec<RichLine>,
    frags: Vec<Fragment>,
    shift: Vec<f32>,
}

pub struct RichText {
    pub font: Font,
    pub color: ColorRef,
    pub selectable: bool,
    pub click_through: bool,
    pub single_line: bool,
    pub on_span_click: Option<Rc<dyn Fn(&mut Ui, &str)>>,

    spans: Vec<Span>,
    text: String,
    offs: Vec<usize>,
    rev: u64,

    // span fonts, keyed on (rev, base font key)
    fonts: Vec<Font>,
    fonts_rev: u64,
    fonts_key: Arc<str>,

    last_size: Option<(u64, i32, Arc<str>, Size)>,
    layout: RichLayout,
    press_span: i32,
    hover_span: i32,
    over_text: bool,

    // scratch
    bxs: Vec<f32>,
    bbos: Vec<usize>,
    rx: Vec<f32>,
    words: Vec<(usize, usize)>,
}

/// Sum of fragment widths over bytes [a, b) (Go measureRange/pieces, no allocation).
fn measure_range(cx: &Ui, text: &str, offs: &[usize], fonts: &[Font], a: usize, b: usize) -> f32 {
    let mut x = 0.0f32;
    for i in 0..fonts.len() {
        let (mut lo, hi) = (a.max(offs[i]), b.min(offs[i + 1]));
        while lo < hi {
            if text.as_bytes()[lo] == b'\t' {
                let stop = cx.measure(&fonts[i], " ").width * TAB_SIZE;
                x = text::next_tab_stop(x, stop);
                lo += 1;
                continue;
            }
            let end = text[lo..hi].find('\t').map_or(hi, |t| lo + t);
            x += cx.measure(&fonts[i], &text[lo..end]).width;
            lo = end;
        }
    }
    x
}

/// Go `pieces`: fragments for bytes [a, b), appended to `out`.
fn pieces(cx: &Ui, text: &str, offs: &[usize], fonts: &[Font], a: usize, b: usize, out: &mut Vec<Fragment>) {
    let mut x = 0.0f32;
    for i in 0..fonts.len() {
        let (mut lo, hi) = (a.max(offs[i]), b.min(offs[i + 1]));
        while lo < hi {
            if text.as_bytes()[lo] == b'\t' {
                let stop = cx.measure(&fonts[i], " ").width * TAB_SIZE;
                let w = text::next_tab_stop(x, stop) - x;
                out.push(Fragment { span: i, start: lo, x, w, tab: true, text: Arc::from("") });
                x += w;
                lo += 1;
                continue;
            }
            let end = text[lo..hi].find('\t').map_or(hi, |t| lo + t);
            let w = cx.measure(&fonts[i], &text[lo..end]).width;
            out.push(Fragment { span: i, start: lo, x, w, tab: false, text: Arc::from(&text[lo..end]) });
            x += w;
            lo = end;
        }
    }
}

/// Go `fitEnd`: the last rune start in the line whose prefix fits `w`.
fn fit_end(measure: &mut impl FnMut(usize, usize) -> f32, s: &str, ln: Line, w: f32) -> usize {
    let ends: Vec<usize> = s[ln.start..ln.end].char_indices().map(|(i, _)| ln.start + i).collect();
    if ends.is_empty() {
        return ln.start;
    }
    let (mut lo, mut hi) = (0usize, ends.len() - 1);
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        if measure(ln.start, ends[mid]) <= w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    ends[lo]
}

impl RichText {
    pub fn new(font: Font, color: Option<ColorRef>) -> Self {
        RichText {
            font,
            color: color.unwrap_or_default(),
            selectable: false,
            click_through: false,
            single_line: false,
            on_span_click: None,
            spans: Vec::new(),
            text: String::new(),
            offs: vec![0],
            rev: 0,
            fonts: Vec::new(),
            fonts_rev: u64::MAX,
            fonts_key: Arc::from(""),
            last_size: None,
            layout: RichLayout::default(),
            press_span: -1,
            hover_span: -1,
            over_text: false,
            bxs: Vec::new(),
            bbos: Vec::new(),
            rx: Vec::new(),
            words: Vec::new(),
        }
    }

    /// Replace the spans without a Ui (before mounting).
    pub fn with_spans(mut self, spans: Vec<Span>) -> Self {
        self.store_spans(spans);
        self
    }

    fn store_spans(&mut self, spans: Vec<Span>) {
        self.spans = spans;
        self.offs.clear();
        self.text.clear();
        for s in &self.spans {
            self.offs.push(self.text.len());
            self.text.push_str(&s.text);
        }
        self.offs.push(self.text.len());
        self.rev += 1;
        self.hover_span = -1;
        self.press_span = -1;
    }

    /// Go `SetSpans`.
    pub fn set_spans(&mut self, cx: &mut Ui, id: WidgetId, spans: Vec<Span>) {
        self.store_spans(spans);
        cx.invalidate_widget(id);
    }

    pub fn spans(&self) -> &[Span] {
        &self.spans
    }

    /// The concatenated span text (Go `Text()`).
    pub fn text(&self) -> &str {
        &self.text
    }

    fn span_font(&self, s: &Span) -> Font {
        let weight = if s.bold { 700 } else { self.font.weight };
        let family: Arc<str> = if s.font.is_empty() { self.font.family.clone() } else { Arc::from(s.font.as_str()) };
        gfx::new_font(self.font.size, FontOpts { weight, italic: s.italic, mono: s.mono, family })
    }

    fn ensure_fonts(&mut self) {
        if self.fonts_rev == self.rev && self.fonts_key == self.font.key {
            return;
        }
        let fonts: Vec<Font> = self.spans.iter().map(|s| self.span_font(s)).collect();
        self.fonts = fonts;
        self.fonts_rev = self.rev;
        self.fonts_key = self.font.key.clone();
    }

    /// Go `layout(w)`: (re)build `self.layout` for width `w` if stale.
    fn layout(&mut self, cx: &Ui, w: f32) {
        let epoch = cx.measure_epoch();
        {
            let c = &self.layout;
            if c.valid
                && c.rev == self.rev
                && c.font_key == self.font.key
                && c.epoch == epoch
                && abs32(c.w - w) < 0.5
                && c.single_line == self.single_line
            {
                return;
            }
        }
        self.ensure_fonts();
        let l = &mut self.layout;
        l.valid = true;
        l.rev = self.rev;
        l.epoch = epoch;
        l.font_key = self.font.key.clone();
        l.w = w;
        l.single_line = self.single_line;
        l.elided = false;
        l.lines.clear();
        l.frags.clear();
        l.shift.clear();
        let base = cx.measure(&self.font, "Mg").ascent;
        for f in &self.fonts {
            l.shift.push(base - cx.measure(f, "Mg").ascent);
        }
        let (text, offs, fonts) = (&self.text, &self.offs[..], &self.fonts[..]);
        let mut measure = |a: usize, b: usize| measure_range(cx, text, offs, fonts, a, b);
        let wrap_w = if self.single_line { f32::MAX } else { w.max(1.0) };
        let wrapped = text::wrap_ranges(&mut measure, text, wrap_w);
        let mut lines: &[Line] = &wrapped;
        let elided_line;
        if self.single_line && !wrapped.is_empty() && w > 0.0 {
            let mut ln = wrapped[0];
            if measure(ln.start, ln.end) > w {
                let ell = cx.measure(&self.font, "…").width;
                ln.end = fit_end(&mut measure, text, ln, w - ell);
                elided_line = [ln];
                lines = &elided_line;
                l.elided = true;
            }
        }
        for &ln in lines {
            let f0 = l.frags.len();
            pieces(cx, text, offs, fonts, ln.start, ln.end, &mut l.frags);
            l.lines.push(RichLine { line: ln, f0, f1: l.frags.len() });
        }
    }

    /// Go `lineBoundaries` → (`self.bxs`, `self.bbos`) for layout line `li`.
    fn line_boundaries(&mut self, cx: &Ui, li: usize) {
        self.bxs.clear();
        self.bbos.clear();
        let rl = self.layout.lines[li];
        for f in &self.layout.frags[rl.f0..rl.f1] {
            if f.tab {
                self.bxs.push(f.x);
                self.bbos.push(f.start);
                continue;
            }
            let n = f.text.chars().count();
            let run = cx.measure(&self.fonts[f.span], &f.text);
            rune_boundary_xs(&run, n, &mut self.rx);
            for (i, (o, _)) in f.text.char_indices().enumerate() {
                self.bxs.push(f.x + self.rx[i]);
                self.bbos.push(f.start + o);
            }
        }
        let end_x = if rl.f1 > rl.f0 {
            let last = &self.layout.frags[rl.f1 - 1];
            last.x + last.w
        } else {
            0.0
        };
        self.bxs.push(end_x);
        self.bbos.push(rl.line.end);
    }

    fn line_at(&self, cx: &Ui, id: WidgetId, y: f32) -> Option<usize> {
        let n = self.layout.lines.len();
        if n == 0 {
            return None;
        }
        let (_, adv) = line_metrics(cx, &self.font);
        Some((((y - cx.bounds(id).y) / adv) as i32).clamp(0, n as i32 - 1) as usize)
    }

    fn byte_at_point(&mut self, cx: &Ui, id: WidgetId, x: f32, y: f32) -> usize {
        let b = cx.bounds(id);
        self.layout(cx, b.w);
        let Some(li) = self.line_at(cx, id, y) else { return 0 };
        self.line_boundaries(cx, li);
        self.bbos[nearest_boundary(&self.bxs, x - b.x)]
    }

    /// Go `xAtByte` over the boundaries currently in `bxs/bbos`.
    fn x_at_byte(xs: &[f32], bos: &[usize], bo: usize) -> f32 {
        let mut x = xs[0];
        for (i, &b) in bos.iter().enumerate() {
            if b > bo {
                break;
            }
            x = xs[i];
        }
        x
    }

    fn span_at(&mut self, cx: &Ui, id: WidgetId, x: f32, y: f32) -> i32 {
        let b = cx.bounds(id);
        self.layout(cx, b.w);
        let Some(li) = self.line_at(cx, id, y) else { return -1 };
        let (_, adv) = line_metrics(cx, &self.font);
        let top = b.y + li as f32 * adv;
        if y < top || y >= top + adv {
            return -1;
        }
        let lx = x - b.x;
        let rl = self.layout.lines[li];
        for f in &self.layout.frags[rl.f0..rl.f1] {
            if lx >= f.x && lx < f.x + f.w {
                return f.span as i32;
            }
        }
        -1
    }

    fn action_span_at(&mut self, cx: &Ui, id: WidgetId, x: f32, y: f32) -> i32 {
        let i = self.span_at(cx, id, x, y);
        if i >= 0 && !self.spans[i as usize].action.is_empty() {
            i
        } else {
            -1
        }
    }

    fn pointer_span_at(&mut self, cx: &Ui, id: WidgetId, x: f32, y: f32) -> i32 {
        let i = self.span_at(cx, id, x, y);
        if i >= 0 && (!self.spans[i as usize].action.is_empty() || !self.spans[i as usize].tip.is_empty()) {
            i
        } else {
            -1
        }
    }

    fn has_pointer_spans(&self) -> bool {
        self.spans.iter().any(|s| !s.action.is_empty() || !s.tip.is_empty())
    }

    /// Go MinContentWidth (grid.go probes it): widest unbreakable word.
    pub fn min_content_width(&mut self, cx: &mut Ui, id: WidgetId) -> Option<f32> {
        <Self as Widget>::min_content_width(self, cx, id)
    }

    /// Go GlyphText: byte range of the concatenated text.
    pub fn glyph_text_of(&self, start: i32, end: i32) -> String {
        let n = self.text.len() as i32;
        let s = floor_boundary(&self.text, start.min(end).clamp(0, n) as usize);
        let e = floor_boundary(&self.text, start.max(end).clamp(0, n) as usize);
        self.text[s..e].to_string()
    }
}

impl Widget for RichText {
    fn intrinsic_size(&mut self, cx: &mut Ui, _id: WidgetId) -> Size {
        let epoch = cx.measure_epoch();
        if let Some((rev, ep, key, size)) = &self.last_size {
            if *rev == self.rev && *ep == epoch && *key == self.font.key {
                return *size;
            }
        }
        self.ensure_fonts();
        let (line_h, _) = line_metrics(cx, &self.font);
        let w = measure_range(cx, &self.text, &self.offs, &self.fonts, 0, self.text.len());
        let size = Size { w: ceil32(w), h: ceil32(line_h) };
        self.last_size = Some((self.rev, epoch, self.font.key.clone(), size));
        size
    }

    fn height_for_width(&mut self, cx: &mut Ui, _id: WidgetId, w: f32) -> Option<f32> {
        if self.single_line {
            return None;
        }
        self.layout(cx, w);
        Some(wrapped_height(cx, &self.font, self.layout.lines.len()))
    }

    fn min_content_width(&mut self, cx: &mut Ui, _id: WidgetId) -> Option<f32> {
        if self.single_line {
            return None;
        }
        self.ensure_fonts();
        word_ranges(&self.text, &mut self.words);
        let mut w = 0.0f32;
        for &(a, b) in &self.words {
            w = w.max(measure_range(cx, &self.text, &self.offs, &self.fonts, a, b));
        }
        Some(ceil32(w))
    }

    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        self.selectable || self.has_pointer_spans()
    }

    fn hit_test(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) -> Option<WidgetId> {
        if self.click_through && self.pointer_span_at(cx, id, x, y) < 0 {
            return None;
        }
        hit_test_default(self, cx, id, x, y)
    }

    fn tip_at(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) -> String {
        let i = self.span_at(cx, id, x, y);
        if i >= 0 {
            self.spans[i as usize].tip.clone()
        } else {
            String::new()
        }
    }

    fn cursor(&self, _cx: &Ui, _id: WidgetId) -> &'static str {
        if self.hover_span >= 0 {
            "pointer"
        } else if self.selectable && self.over_text {
            "text"
        } else {
            ""
        }
    }

    fn semantics(&self, _cx: &Ui, _id: WidgetId) -> Option<Semantic> {
        if self.text.is_empty() {
            return None;
        }
        Some(Semantic { role: Role::Text, label: self.text.clone(), ..Default::default() })
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let b = cx.bounds(id);
        self.layout(cx, b.w);
        let (line_h, adv) = line_metrics(cx, &self.font);
        let sel = ordered_selection(cx, id);
        let radius = gfx::corner_radius(metrics().radius_control / 2.0);
        let base_color = self.color.get();
        for i in 0..self.layout.lines.len() {
            let rl = self.layout.lines[i];
            let y = b.y + i as f32 * adv;
            for f in &self.layout.frags[rl.f0..rl.f1] {
                if let Some(bg) = &self.spans[f.span].bg {
                    dl.fill(gfx::r(b.x + f.x - SPAN_BG_PAD, y, f.w + 2.0 * SPAN_BG_PAD, line_h), bg.get(), radius);
                }
            }
            if let Some((s, e)) = sel {
                if e > s {
                    self.line_boundaries(cx, i);
                    let (xs, bos) = (&self.bxs, &self.bbos);
                    paint_selection_band(dl, s, e, rl.line, |bo| Self::x_at_byte(xs, bos, bo), b.x, y, line_h);
                }
            }
            for f in &self.layout.frags[rl.f0..rl.f1] {
                if f.tab {
                    continue;
                }
                let sp = &self.spans[f.span];
                let c = sp.color.as_ref().map_or(base_color, ColorRef::get);
                let font = &self.fonts[f.span];
                let shift = self.layout.shift[f.span];
                dl.text(f.text.clone(), b.x + f.x, y + shift, font.clone(), c);
                if sp.underline {
                    let baseline = y + shift + cx.measure(font, "Mg").ascent;
                    dl.fill_crisp(gfx::r(b.x + f.x, baseline + 1.0, f.w, 1.0), c);
                }
            }
            if self.layout.elided && rl.f1 > rl.f0 {
                let end = &self.layout.frags[rl.f1 - 1];
                dl.text(ELLIPSIS.clone(), b.x + end.x + end.w, y, self.font.clone(), base_color);
            }
        }
    }

    fn glyph_text(&self, _cx: &Ui, _id: WidgetId, start: i32, end: i32) -> Option<String> {
        Some(self.glyph_text_of(start, end))
    }

    fn on_pointer_hover(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        self.hover_span = self.action_span_at(cx, id, x, y);
        self.over_text = self.span_at(cx, id, x, y) >= 0;
    }

    fn on_hover_change(&mut self, _cx: &mut Ui, _id: WidgetId, hovered: bool) {
        if !hovered {
            self.hover_span = -1;
            self.over_text = false;
        }
    }

    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32, detail: i32) {
        self.press_span = self.action_span_at(cx, id, x, y);
        if self.selectable {
            let bo = self.byte_at_point(cx, id, x, y);
            let text = std::mem::take(&mut self.text);
            press_selection(cx, id, &text, bo, detail);
            self.text = text;
        }
    }

    fn on_pointer_drag(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        if self.selectable {
            let bo = self.byte_at_point(cx, id, x, y);
            cx.move_selection_end(id, bo as i32);
        }
    }

    fn on_pointer_up(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        let pressed = self.press_span;
        self.press_span = -1;
        if pressed < 0 || self.span_at(cx, id, x, y) != pressed {
            return;
        }
        if cx.selection_for(id).is_some_and(|s| s.start != s.end) {
            return;
        }
        cx.widget_sound(id, "press");
        if let Some(f) = self.on_span_click.clone() {
            let action = self.spans[pressed as usize].action.clone();
            f(cx, &action);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use crate::widget::Anchors;
    use crate::widgets::Panel;
    use std::cell::RefCell;

    fn sp(t: &str) -> Span {
        Span { text: t.into(), ..Default::default() }
    }

    /// Go `mountRich`: RichText anchored left/right/top in a Panel root, one frame at width `w`.
    fn mount_rich(u: &mut Ui, w: f32, spans: Vec<Span>) -> WidgetId {
        let r = RichText::new(gfx::new_font(13.0, FontOpts::default()), None).with_spans(spans);
        let r = u.create(r);
        u.core_mut(r).unwrap().anchors = Some(Anchors { left: Some(0.0), right: Some(0.0), top: Some(0.0), ..Default::default() });
        let root = u.create(Panel::new());
        u.add(root, r);
        u.set_root(root);
        u.build_frame(w, 300.0);
        r
    }

    fn paint(u: &mut Ui, r: WidgetId) -> Vec<(String, f32, f32)> {
        let mut dl = DisplayList::new();
        u.with_widget(r, |w, cx| w.paint_self(cx, r, &mut dl));
        painted_text(&dl.cmds)
    }

    fn set<F: FnOnce(&mut RichText)>(u: &mut Ui, r: WidgetId, f: F) {
        u.with::<RichText, _>(r, |t, _| f(t));
    }

    #[test]
    fn rich_wrap() {
        let mut u = rich_ui();
        let r = mount_rich(&mut u, 50.0, vec![sp("foo"), Span { text: "bar baz".into(), bold: true, ..Default::default() }]);
        let got = paint(&mut u, r);
        assert_eq!(got, vec![("foo".into(), 0.0, 0.0), ("bar".into(), 21.0, 0.0), ("baz".into(), 0.0, 16.0)]);
        assert_eq!(u.bounds(r).h, 29.0, "two lines of 13px with 25% leading");
    }

    #[test]
    fn rich_height() {
        let mut u = rich_ui();
        let r = mount_rich(&mut u, 200.0, vec![sp("aaaa "), Span { text: "bbbb".into(), mono: true, ..Default::default() }]);
        let h = |u: &mut Ui, w| u.with_widget(r, |wd, cx| wd.height_for_width(cx, r, w)).flatten();
        assert_eq!(h(&mut u, 80.0), Some(13.0));
        assert_eq!(h(&mut u, 70.0), Some(29.0));
    }

    #[test]
    fn rich_selection() {
        let mut u = rich_ui();
        let r = mount_rich(&mut u, 50.0, vec![sp("foo"), Span { text: "bar baz".into(), bold: true, ..Default::default() }]);
        set(&mut u, r, |t| t.selectable = true);
        u.pointer_down(28.0, 5.0);
        u.pointer_move(14.0, 20.0);
        u.pointer_up(14.0, 20.0);
        assert_eq!(selected_text(&u), "ar ba");
        click(&mut u, 10.0, 5.0);
        click(&mut u, 10.0, 5.0);
        assert_eq!(selected_text(&u), "foobar", "double-click selects the word across spans");
    }

    #[test]
    fn span_click() {
        let mut u = rich_ui();
        let cursor = Rc::new(RefCell::new(String::new()));
        let c2 = cursor.clone();
        u.set_cursor = Some(Box::new(move |n| *c2.borrow_mut() = n.to_string()));
        let r = mount_rich(&mut u, 200.0, vec![sp("see "), Span { text: "here".into(), action: "open".into(), ..Default::default() }, sp(" now")]);
        let fired: Rc<RefCell<Vec<String>>> = Rc::default();
        let f2 = fired.clone();
        set(&mut u, r, |t| {
            t.selectable = true;
            t.on_span_click = Some(Rc::new(move |_, a: &str| f2.borrow_mut().push(a.into())));
        });
        click(&mut u, 40.0, 5.0);
        assert_eq!(*fired.borrow(), vec!["open"]);
        drag(&mut u, (30.0, 5.0), (50.0, 5.0));
        assert_eq!(fired.borrow().len(), 1, "a drag that selected text must not fire");
        assert_ne!(selected_text(&u), "");
        click(&mut u, 10.0, 5.0);
        assert_eq!(fired.borrow().len(), 1, "plain text does not fire");
        u.pointer_move(40.0, 5.0);
        assert_eq!(*cursor.borrow(), "pointer");
        u.pointer_move(10.0, 5.0);
        assert_eq!(*cursor.borrow(), "text");
    }

    #[test]
    fn span_click_plain() {
        let mut u = rich_ui();
        let r = mount_rich(&mut u, 200.0, vec![Span { text: "go".into(), action: "run".into(), ..Default::default() }]);
        let fired: Rc<RefCell<Vec<String>>> = Rc::default();
        let f2 = fired.clone();
        set(&mut u, r, |t| t.on_span_click = Some(Rc::new(move |_, a: &str| f2.borrow_mut().push(a.into()))));
        click(&mut u, 5.0, 5.0);
        assert_eq!(*fired.borrow(), vec!["run"]);
    }

    #[test]
    fn rich_tabs() {
        let mut u = rich_ui();
        let r = mount_rich(
            &mut u,
            500.0,
            vec![
                sp("a\tx\n"),
                Span { text: "ab".into(), bold: true, ..Default::default() },
                Span { text: "cd\ty\n".into(), mono: true, ..Default::default() },
                sp("abcdefghi\tz"),
            ],
        );
        let got = paint(&mut u, r);
        let stop = 7.0 * TAB_SIZE;
        assert!(got.iter().all(|p| !p.0.contains('\t')), "tab reached the shaper: {got:?}");
        let find = |s: &str| got.iter().find(|p| p.0 == s).map(|p| (p.1, p.2));
        assert_eq!(find("x"), Some((stop, 0.0)));
        assert_eq!(find("y"), Some((10.0 * TAB_SIZE, 16.0)));
        assert_eq!(find("z"), Some((2.0 * stop, 32.0)));
    }

    #[test]
    fn mono_tabs() {
        let mut u = rich_ui();
        let r = mount_rich(
            &mut u,
            500.0,
            vec![Span { text: "\tx\n".into(), mono: true, ..Default::default() }, Span { text: "        x".into(), mono: true, ..Default::default() }],
        );
        let xs: Vec<f32> = paint(&mut u, r)
            .into_iter()
            .filter(|p| p.0.trim() == "x")
            .map(|p| p.1 + p.0.find('x').unwrap() as f32 * 10.0)
            .collect();
        assert_eq!(xs.len(), 2);
        assert_eq!(xs[0], xs[1], "tab and 8 spaces land on the same column");
    }

    #[test]
    fn span_click_through() {
        let mut u = rich_ui();
        let r = mount_rich(
            &mut u,
            200.0,
            vec![sp("see "), Span { text: "here".into(), action: "open".into(), tip: "https://h2g2.example/42".into(), ..Default::default() }],
        );
        set(&mut u, r, |t| t.click_through = true);
        let root = u.root.unwrap();
        assert_ne!(u.hit_test(root, 10.0, 5.0), Some(r), "plain text of a click-through RichText took the pointer");
        assert_eq!(u.hit_test(root, 40.0, 5.0), Some(r));
        let tip = u.with_widget(r, |w, cx| w.tip_at(cx, r, 40.0, 5.0)).unwrap();
        assert_eq!(tip, "https://h2g2.example/42");
    }

    #[test]
    fn rich_single_line() {
        let mut u = rich_ui();
        let r = mount_rich(&mut u, 60.0, vec![sp("Mostly harmless, "), Span { text: "https://h2g2.example/earth".into(), action: "open".into(), ..Default::default() }]);
        let (n, elided, kept) = u
            .with::<RichText, _>(r, |t, cx| {
                t.single_line = true;
                t.layout(cx, 60.0);
                let l = &t.layout;
                (l.lines.len(), l.elided, t.text[l.lines[0].line.start..l.lines[0].line.end].to_string())
            })
            .unwrap();
        assert_eq!((n, elided), (1, true));
        assert_eq!(kept, "Mostly ");
    }

    #[test]
    fn selection_menu() {
        let mut u = rich_ui();
        let r = mount_rich(&mut u, 200.0, vec![sp("foo "), Span { text: "bar".into(), bold: true, ..Default::default() }]);
        set(&mut u, r, |t| t.selectable = true);
        click(&mut u, 35.0, 5.0);
        click(&mut u, 35.0, 5.0);
        assert_eq!(selected_text(&u), "bar");
        let sel = u.selection_for(r).unwrap();
        assert_eq!((sel.start.min(sel.end), sel.start.max(sel.end)), (4, 7));
    }

    #[test]
    fn selection_autoscroll() {
        use crate::containers::ScrollView;
        let mut u = rich_ui();
        let lines: Vec<String> = (0..40).map(|i| format!("line {i:02}")).collect();
        let r = RichText::new(gfx::new_font(13.0, FontOpts::default()), None).with_spans(vec![sp(&lines.join("\n"))]);
        let r = u.create(r);
        u.with::<RichText, _>(r, |t, _| t.selectable = true);
        u.core_mut(r).unwrap().anchors = Some(Anchors { left: Some(0.0), right: Some(0.0), top: Some(0.0), ..Default::default() });
        let sv = ScrollView::create(&mut u);
        u.core_mut(sv).unwrap().frame = Some(gfx::r(0.0, 0.0, 200.0, 100.0));
        u.add(sv, r);
        let root = u.create(Panel::new());
        u.add(root, sv);
        u.set_root(root);
        let draw = |u: &mut Ui| {
            u.build_frame(200.0, 300.0);
        };
        let held = |u: &mut Ui, x: f32, y: f32| {
            u.pointer_move(x, y);
            for _ in 0..60 {
                if u.tick_in().is_none() {
                    break;
                }
                u.note_tick();
                draw(u);
            }
        };
        let scroll_y = |u: &mut Ui| u.with::<ScrollView, _>(sv, |s, _| s.scroller.scroll_y).unwrap();
        draw(&mut u);

        u.pointer_down(2.0, 5.0);
        held(&mut u, 199.0, 160.0);
        assert_ne!(scroll_y(&mut u), 0.0, "dragging below the scroll view did not scroll it");
        let got = selected_text(&u);
        assert!(got.starts_with("line 00") && got.ends_with("line 39"), "selected {got:?}");
        u.pointer_up(199.0, 160.0);
        assert_eq!(u.tick_in(), None, "still ticking after release");

        u.pointer_down(60.0, 90.0);
        held(&mut u, 0.0, -40.0);
        assert_eq!(scroll_y(&mut u), 0.0);
        assert!(selected_text(&u).starts_with("line 00"));
        u.pointer_up(0.0, -40.0);
    }
}
