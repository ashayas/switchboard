//! Port of terminal/ui/termgrid.go: the terminal cell grid used by the cterm port.
//!
//! Performance: runs are segmented into paintable pieces (text spans, geometric
//! glyphs, wide graphemes) once, when a line is set, and the pieces hold
//! `Arc<str>`s so `paint_self` only clones refcounts; fonts are cached per
//! (size, family). Painting a frame performs no heap allocation of its own.

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use caution_gfx::{Color, DisplayList, Font, FontOpts, Rect, RectOpts, TRANSPARENT};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthChar;

use crate::termglyph::{cell_glyph, paint_cell_glyph};
use crate::{Key, Ui, Widget, WidgetId};

/// Caret blink period and how long it blinks after activity (Go textfield.go tfBlink/tfBlinkFor).
pub(crate) const TF_BLINK: Duration = Duration::from_millis(530);
pub(crate) const TF_BLINK_FOR: Duration = Duration::from_secs(10);


#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnderStyle {
    /// Go "" — no underline unless `under` is set (then single).
    #[default]
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

impl UnderStyle {
    /// Go stores the style as a string; any non-empty unknown value paints a single line.
    pub fn parse(s: &str) -> Self {
        match s {
            "" => UnderStyle::None,
            "double" => UnderStyle::Double,
            "curly" => UnderStyle::Curly,
            "dotted" => UnderStyle::Dotted,
            "dashed" => UnderStyle::Dashed,
            _ => UnderStyle::Single,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TermRun {
    pub x: i32,
    pub text: Arc<str>,
    /// Explicit cell count; 0 means measure `text`.
    pub cells: i32,
    pub fg: Option<Color>,
    pub bg: Option<Color>,
    pub under_color: Option<Color>,
    pub bold: bool,
    pub italic: bool,
    pub under: bool,
    pub strike: bool,
    pub faint: bool,
    pub under_style: UnderStyle,
}

#[derive(Clone, Debug, Default)]
pub struct TermCursor {
    pub x: i32,
    pub y: i32,
    pub cells: i32,
    pub visible: bool,
    pub blink: bool,
    /// "block" (default), "bar" or "underline".
    pub shape: Arc<str>,
    pub ch: Arc<str>,
    pub fg: Option<Color>,
    pub bg: Option<Color>,
}

/// Payload of `on_input` (Go: map[string]any{"t":..,"paste":..} or {"k","ctrl","alt","shift"}).
#[derive(Clone, Debug, PartialEq)]
pub enum TermInput {
    Text { t: String, paste: bool },
    Key { k: String, ctrl: bool, alt: bool, shift: bool },
}

/// Payload of `on_mouse` (Go: map[string]any). Optional keys are only present when Go sets them.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct TermMouse {
    pub kind: &'static str,
    pub x: i32,
    pub y: i32,
    pub button: i32,
    pub count: Option<i32>,
    pub ctrl: Option<bool>,
    pub shift: Option<bool>,
    pub alt: Option<bool>,
    pub dx: Option<i32>,
    pub dy: Option<i32>,
}

#[derive(Clone, Debug)]
enum Piece {
    /// A span of single-width graphemes drawn as one text command.
    Text { col: i32, text: Arc<str> },
    /// A box-drawing / block glyph drawn as rects in one cell.
    Glyph { col: i32, ch: char },
    /// A wide (or zero-width) grapheme drawn alone at its column.
    Wide { col: i32, text: Arc<str> },
}

#[derive(Clone, Debug, Default)]
struct PreparedRun {
    cells: i32,
    pieces: Vec<Piece>,
}

#[derive(Clone, Debug, Default)]
struct Line {
    runs: Vec<TermRun>,
    prepared: Vec<PreparedRun>,
}

#[derive(Clone, Debug, Default)]
struct FontCache {
    size: f32,
    family: Arc<str>,
    valid: bool,
    /// regular, bold, italic, bold-italic
    fonts: [Font; 4],
}


pub type TermInputFn = Rc<dyn Fn(&mut Ui, TermInput)>;
pub type TermMouseFn = Rc<dyn Fn(&mut Ui, TermMouse)>;

pub struct TermGrid {
    pub font_size: f32,
    pub family: Arc<str>,
    pub pad: f32,
    pub fg: Color,
    pub bg: Color,
    pub caret: TermCursor,

    pub on_input: Option<TermInputFn>,
    pub on_mouse: Option<TermMouseFn>,
    pub on_grid_size: Option<Rc<dyn Fn(&mut Ui, i32, i32)>>,
    pub on_focus: Option<Rc<dyn Fn(&mut Ui, bool)>>,

    lines: Vec<Line>,
    fonts: FontCache,

    pub(crate) focused: bool,
    pub(crate) cols: i32,
    pub(crate) rows: i32,
    swallow_until: Option<Instant>,
    swallow_key: String,
    last_activity: Option<Instant>,
    hover_x: f32,
    hover_y: f32,
    hover_cell: (i32, i32),
    wheel_acc: f32,
    wheel_acc_x: f32,
    down_cell: (i32, i32),
    held: i32,
}

impl Default for TermGrid {
    fn default() -> Self {
        Self::new()
    }
}

impl TermGrid {
    pub fn new() -> Self {
        TermGrid {
            font_size: 14.0,
            family: Arc::from(""),
            pad: 0.0,
            fg: caution_gfx::hex("#d0d0d0"),
            bg: caution_gfx::hex("#1c1c1c"),
            caret: TermCursor::default(),
            on_input: None,
            on_mouse: None,
            on_grid_size: None,
            on_focus: None,
            lines: Vec::new(),
            fonts: FontCache::default(),
            focused: false,
            cols: 0,
            rows: 0,
            swallow_until: None,
            swallow_key: String::new(),
            last_activity: None,
            hover_x: 0.0,
            hover_y: 0.0,
            hover_cell: (-1, -1),
            wheel_acc: 0.0,
            wheel_acc_x: 0.0,
            down_cell: (0, 0),
            held: 0,
        }
    }

    /// Replaces row `y`'s runs (Go: `t.Lines[y] = runs`). Segmentation happens here, not in
    /// paint. The caller invalidates the widget (`cx.invalidate_widget(id)`).
    pub fn set_line(&mut self, y: usize, runs: Vec<TermRun>) {
        if self.lines.len() <= y {
            self.lines.resize_with(y + 1, Line::default);
        }
        let line = &mut self.lines[y];
        line.prepared.clear();
        line.prepared.extend(runs.iter().map(prepare_run));
        line.runs = runs;
    }

    /// Removes row `y` (Go: `delete(t.Lines, y)`).
    pub fn clear_line(&mut self, y: usize) {
        if let Some(line) = self.lines.get_mut(y) {
            line.runs.clear();
            line.prepared.clear();
        }
    }

    /// Removes every row (Go: `t.Lines = map[int][]TermRun{}`).
    pub fn clear_lines(&mut self) {
        for line in &mut self.lines {
            line.runs.clear();
            line.prepared.clear();
        }
    }

    pub fn line(&self, y: usize) -> &[TermRun] {
        self.lines.get(y).map(|l| l.runs.as_slice()).unwrap_or(&[])
    }

    pub fn grid_size(&self) -> (i32, i32) {
        (self.cols, self.rows)
    }

    fn sync_fonts(&mut self) {
        let fc = &mut self.fonts;
        if fc.valid && fc.size == self.font_size && *fc.family == *self.family {
            return;
        }
        let mk = |weight: i32, italic: bool| {
            Font::new(self.font_size, FontOpts { weight, italic, mono: true, family: self.family.clone() })
        };
        fc.fonts = [mk(400, false), mk(700, false), mk(400, true), mk(700, true)];
        fc.size = self.font_size;
        fc.family = self.family.clone();
        fc.valid = true;
    }

    /// Cell width and height (Go `cell()`).
    pub(crate) fn cell(&mut self, cx: &Ui) -> (f32, f32) {
        if cx.measure.is_none() {
            return (self.font_size * 0.6, self.font_size * 1.2);
        }
        self.sync_fonts();
        let r = cx.measure(&self.fonts.fonts[0], "MMMMMMMMMM");
        (r.width / 10.0, (r.ascent + r.descent).ceil())
    }

    fn paint_cursor(&self, cx: &Ui, dl: &mut DisplayList, col_x: &dyn Fn(i32) -> f32, row_y: &dyn Fn(i32) -> f32, ch: f32) {
        let c = &self.caret;
        if !c.visible || c.y >= self.rows || c.x >= self.cols || !self.caret_on(cx) {
            return;
        }
        let n = if c.cells > 0 { c.cells } else { (string_width(&c.ch) as i32).max(1) };
        let (x, y) = (col_x(c.x), row_y(c.y));
        let w = col_x(c.x + n) - x;
        let ink = c.fg.unwrap_or(self.fg);
        let paper = c.bg.unwrap_or(self.bg);
        let bx = Rect::new(x, y, w, ch);
        if !self.focused || cx.window_inactive() {
            dl.rect(bx, TRANSPARENT, RectOpts { border_width: 1.0, border_color: Some(ink), ..Default::default() });
        } else if &*c.shape == "bar" {
            dl.fill(Rect::new(x, y, 2.0, ch), ink, Default::default());
        } else if &*c.shape == "underline" {
            dl.fill(Rect::new(x, y + ch - 2.0, w, 2.0), ink, Default::default());
        } else {
            dl.fill(bx, ink, Default::default());
            if !c.ch.is_empty() && !is_blank(&c.ch) {
                dl.text(c.ch.clone(), x, y, self.fonts.fonts[0].clone(), paper);
            }
        }
    }

    pub(crate) fn cell_at(&mut self, cx: &Ui, id: WidgetId, x: f32, y: f32) -> (i32, i32) {
        let (cw, ch) = self.cell(cx);
        let b = cx.bounds(id);
        let c = ((x - b.x - self.pad) / cw) as i32;
        let r = ((y - b.y - self.pad) / ch) as i32;
        (c.clamp(0, (self.cols - 1).max(0)), r.clamp(0, (self.rows - 1).max(0)))
    }

    fn emit_input(&self, cx: &mut Ui, v: TermInput) {
        if let Some(f) = self.on_input.clone() {
            f(cx, v);
        }
    }

    fn mouse(&mut self, cx: &mut Ui, id: WidgetId, mut v: TermMouse, x: f32, y: f32) {
        let Some(f) = self.on_mouse.clone() else { return };
        let (c, r) = self.cell_at(cx, id, x, y);
        v.x = c;
        v.y = r;
        f(cx, v);
    }

    /// Go `Touch`: restart the caret blink.
    pub fn touch(&mut self, cx: &Ui) {
        self.last_activity = Some(cx.now());
    }

    pub(crate) fn blinks(&self, cx: &Ui) -> bool {
        let c = &self.caret;
        c.blink && c.visible && self.focused && !cx.window_inactive()
    }

    fn since_activity(&self, cx: &Ui) -> Duration {
        // Go's zero time.Time makes time.Since huge; None behaves the same.
        self.last_activity.map(|t| cx.now().saturating_duration_since(t)).unwrap_or(Duration::MAX)
    }

    pub(crate) fn caret_on(&self, cx: &Ui) -> bool {
        if !self.blinks(cx) {
            return true;
        }
        let since = self.since_activity(cx);
        since >= TF_BLINK_FOR || (since.as_nanos() / TF_BLINK.as_nanos()) % 2 == 0
    }

    fn wheel(&mut self, cx: &mut Ui, id: WidgetId, dx: Option<i32>, dy: Option<i32>) {
        let (hx, hy) = (self.hover_x, self.hover_y);
        self.mouse(cx, id, TermMouse { kind: "wheel", button: 1, dx, dy, ..Default::default() }, hx, hy);
    }
}

impl Widget for TermGrid {
    fn layout_children(&mut self, cx: &mut Ui, id: WidgetId) {
        let b = cx.bounds(id);
        cx.layout_into(id, b);
        let (cw, ch) = self.cell(cx);
        if cw <= 0.0 || ch <= 0.0 {
            return;
        }
        let cols = ((b.w - 2.0 * self.pad) / cw) as i32;
        let rows = ((b.h - 2.0 * self.pad) / ch) as i32;
        if cols < 1 || rows < 1 || (cols == self.cols && rows == self.rows) {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        if let Some(f) = self.on_grid_size.clone() {
            f(cx, cols, rows);
        }
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let b = cx.bounds(id);
        dl.fill(b, self.bg, Default::default());
        let (cw, ch) = self.cell(cx);
        self.sync_fonts();
        let (ox, oy) = (b.x + self.pad, b.y + self.pad);
        let col_x = |c: i32| (ox + c as f32 * cw).round();
        let row_y = |r: i32| (oy + r as f32 * ch).round();
        dl.push_clip(b);
        let rows = self.rows.max(0) as usize;
        for y in 0..rows.min(self.lines.len()) {
            let line = &self.lines[y];
            let (top, bottom) = (row_y(y as i32), row_y(y as i32 + 1));
            for (r, p) in line.runs.iter().zip(&line.prepared) {
                let Some(bg) = r.bg else { continue };
                dl.fill_crisp(Rect::new(col_x(r.x), top, col_x(r.x + p.cells) - col_x(r.x), bottom - top), bg);
            }
            for (r, p) in line.runs.iter().zip(&line.prepared) {
                let mut fg = r.fg.unwrap_or(self.fg);
                if r.faint {
                    fg = fg.with_alpha(fg.a * 0.5);
                }
                let x = col_x(r.x);
                let font = &self.fonts.fonts[r.bold as usize + 2 * r.italic as usize];
                for piece in &p.pieces {
                    match piece {
                        Piece::Text { col, text } | Piece::Wide { col, text } => {
                            dl.text(text.clone(), col_x(r.x + col), top, font.clone(), fg);
                        }
                        Piece::Glyph { col, ch: c } => {
                            let gx = col_x(r.x + col);
                            paint_cell_glyph(dl, *c, Rect::new(gx, top, col_x(r.x + col + 1) - gx, ch), fg);
                        }
                    }
                }
                let w = col_x(r.x + p.cells) - x;
                if r.under || r.under_style != UnderStyle::None {
                    let uc = r.under_color.unwrap_or(fg);
                    paint_underline(dl, r.under_style, x, top + ch - 2.0, w, cw, uc);
                }
                if r.strike {
                    dl.fill(Rect::new(x, top + ch / 2.0, w, 1.0), fg, Default::default());
                }
            }
        }
        self.paint_cursor(cx, dl, &col_x, &row_y, ch);
        dl.pop_clip();
    }

    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }
    fn focusable(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }
    fn raw_keys(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }

    fn on_focus_change(&mut self, cx: &mut Ui, id: WidgetId, f: bool) {
        let changed = self.focused != f;
        self.focused = f;
        self.touch(cx);
        cx.invalidate_widget(id);
        if changed {
            if let Some(cb) = self.on_focus.clone() {
                cb(cx, f);
            }
        }
    }

    fn on_key(&mut self, cx: &mut Ui, _id: WidgetId, k: &Key) -> bool {
        self.touch(cx);
        self.swallow_until = None;
        if self.on_input.is_none() {
            return false;
        }
        if k.meta {
            if k.name == "v" {
                if let Some(read) = cx.read_clipboard.as_mut() {
                    let s = read();
                    if !s.is_empty() {
                        self.emit_input(cx, TermInput::Text { t: s, paste: true });
                    }
                    return true;
                }
            }
            return false;
        }
        if cx.host_text && !k.text.is_empty() && !k.ctrl && !k.alt {
            self.emit_input(cx, TermInput::Text { t: k.text.clone(), paste: false });
            return true;
        }
        if k.name == " " && !k.ctrl && !k.alt {
            return false;
        }
        if k.ctrl || k.alt {
            self.swallow_until = Some(cx.now() + Duration::from_millis(60));
            self.swallow_key.clear();
            self.swallow_key.push_str(&k.name);
        }
        self.emit_input(cx, TermInput::Key { k: k.name.clone(), ctrl: k.ctrl, alt: k.alt, shift: k.shift });
        true
    }

    fn on_char(&mut self, cx: &mut Ui, _id: WidgetId, r: char) -> bool {
        self.touch(cx);
        if let Some(until) = self.swallow_until {
            if cx.now() < until {
                self.swallow_until = None;
                if chord_char(r, &self.swallow_key) {
                    return true;
                }
            }
        }
        self.emit_input(cx, TermInput::Text { t: r.to_string(), paste: false });
        true
    }

    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32, count: i32) {
        self.down_cell = self.cell_at(cx, id, x, y);
        self.held = 1;
        self.mouse(cx, id, TermMouse { kind: "press", button: 1, count: Some(count), ..Default::default() }, x, y);
    }

    /// Non-primary buttons and modifier-carrying presses (Go `OnButton`).
    fn on_button(&mut self, cx: &mut Ui, id: WidgetId, button: i32, down: bool, x: f32, y: f32, k: &Key) -> Option<bool> {
        if self.on_mouse.is_none() {
            return Some(false);
        }
        // alt-click reports shift too so apps keep their local selection bypass
        let mut v = TermMouse {
            kind: "release",
            button,
            ctrl: Some(k.ctrl),
            shift: Some(k.shift || k.alt),
            alt: Some(k.alt),
            ..Default::default()
        };
        if !down {
            self.held = 0;
            self.mouse(cx, id, v, x, y);
            return Some(true);
        }
        self.down_cell = self.cell_at(cx, id, x, y);
        self.held = button;
        v.kind = "press";
        self.mouse(cx, id, v, x, y);
        Some(true)
    }

    fn on_pointer_drag(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        let cell = self.cell_at(cx, id, x, y);
        if cell == self.down_cell {
            return;
        }
        self.down_cell = cell;
        let button = self.held.max(1);
        self.mouse(cx, id, TermMouse { kind: "drag", button, ..Default::default() }, x, y);
    }

    fn on_pointer_up(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        self.held = 0;
        self.mouse(cx, id, TermMouse { kind: "release", button: 1, ..Default::default() }, x, y);
    }

    fn on_pointer_hover(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        self.hover_x = x;
        self.hover_y = y;
        let cell = self.cell_at(cx, id, x, y);
        if cell == self.hover_cell {
            return;
        }
        self.hover_cell = cell;
        self.mouse(cx, id, TermMouse { kind: "motion", button: 0, ..Default::default() }, x, y);
    }

    fn is_scroll_target(&self) -> bool {
        true
    }
    fn scrollable(&self, _cx: &Ui, _id: WidgetId) -> bool {
        self.on_mouse.is_some()
    }
    fn scrollable_x(&self, _cx: &Ui, _id: WidgetId) -> bool {
        self.on_mouse.is_some()
    }

    fn scroll_by_x(&mut self, cx: &mut Ui, id: WidgetId, dx: f32) {
        let (cw, _) = self.cell(cx);
        self.wheel_acc_x += dx;
        let notches = (self.wheel_acc_x / cw) as i32;
        if notches == 0 {
            return;
        }
        self.wheel_acc_x -= notches as f32 * cw;
        self.wheel(cx, id, Some(notches), None);
    }

    fn scroll_by(&mut self, cx: &mut Ui, id: WidgetId, dy: f32) {
        let (_, ch) = self.cell(cx);
        self.wheel_acc += dy;
        let notches = (self.wheel_acc / ch) as i32;
        if notches == 0 {
            return;
        }
        self.wheel_acc -= notches as f32 * ch;
        self.wheel(cx, id, None, Some(notches));
    }

    /// Time until the caret's next blink edge; None when it is steady.
    fn blink_tick(&self, cx: &Ui, _id: WidgetId) -> Option<Duration> {
        if !self.blinks(cx) {
            return None;
        }
        let since = self.since_activity(cx);
        if since >= TF_BLINK_FOR {
            return None;
        }
        let into = Duration::from_nanos((since.as_nanos() % TF_BLINK.as_nanos()) as u64);
        Some((TF_BLINK - into).min(TF_BLINK_FOR - since))
    }

    fn note_tick(&mut self, cx: &mut Ui, id: WidgetId) {
        if self.blinks(cx) {
            cx.mark_dirty(id);
        }
    }

    fn on_window_active(&mut self, cx: &mut Ui, id: WidgetId, _active: bool) {
        self.touch(cx);
        cx.invalidate_widget(id);
    }
}

/// Segments a run once: spans of single-width graphemes, geometric glyphs, and lone wide graphemes.
fn prepare_run(r: &TermRun) -> PreparedRun {
    let text: &str = &r.text;
    let mut pieces = Vec::new();
    let mut col = 0i32;
    let mut seg: Option<(usize, i32)> = None; // (byte start, start col)
    let flush = |pieces: &mut Vec<Piece>, seg: &mut Option<(usize, i32)>, end: usize| {
        if let Some((start, c)) = seg.take() {
            let s = &text[start..end];
            if !s.is_empty() && !is_blank(s) {
                pieces.push(Piece::Text { col: c, text: Arc::from(s) });
            }
        }
    };
    for (off, g) in text.grapheme_indices(true) {
        let w = grapheme_width(g) as i32;
        let mut it = g.chars();
        let c = it.next().unwrap_or('\0');
        let single_rune = it.next().is_none();
        if w == 1 && single_rune && cell_glyph(c) {
            flush(&mut pieces, &mut seg, off);
            pieces.push(Piece::Glyph { col, ch: c });
        } else if w == 1 {
            if seg.is_none() {
                seg = Some((off, col));
            }
        } else {
            // wide glyphs come from fallback fonts whose advance is not two cells
            flush(&mut pieces, &mut seg, off);
            if !is_blank(g) {
                pieces.push(Piece::Wide { col, text: Arc::from(g) });
            }
        }
        col += w;
    }
    flush(&mut pieces, &mut seg, text.len());
    let cells = if r.cells > 0 { r.cells } else { col };
    PreparedRun { cells, pieces }
}

fn paint_underline(dl: &mut DisplayList, style: UnderStyle, x: f32, y: f32, w: f32, cw: f32, c: Color) {
    let fill = |dl: &mut DisplayList, r: Rect| dl.fill(r, c, Default::default());
    match style {
        UnderStyle::Double => {
            fill(dl, Rect::new(x, y - 1.0, w, 1.0));
            fill(dl, Rect::new(x, y + 1.0, w, 1.0));
        }
        UnderStyle::Curly => {
            let step = (cw / 2.0).max(2.0);
            let (mut i, mut sx) = (0, x);
            while sx < x + w {
                fill(dl, Rect::new(sx, y - 1.0 + (i % 2) as f32 * 2.0, step.min(x + w - sx), 1.0));
                i += 1;
                sx += step;
            }
        }
        UnderStyle::Dotted => {
            let mut sx = x;
            while sx < x + w {
                fill(dl, Rect::new(sx, y, (x + w - sx).min(1.0), 1.0));
                sx += 3.0;
            }
        }
        UnderStyle::Dashed => {
            let dash = (cw * 0.6).max(2.0);
            let mut sx = x;
            while sx < x + w {
                fill(dl, Rect::new(sx, y, dash.min(x + w - sx), 1.0));
                sx += cw;
            }
        }
        UnderStyle::None | UnderStyle::Single => fill(dl, Rect::new(x, y, w, 1.0)),
    }
}

/// Cell width of one grapheme cluster, following rivo/uniseg's rules:
/// the first rune decides (East Asian Wide/Fullwidth and emoji-presentation
/// pictographs are 2, controls/marks 0), VS16 widens to 2, VS15 narrows a
/// pictograph to 1, and a regional-indicator pair (a flag) is 2.
pub(crate) fn grapheme_width(g: &str) -> usize {
    let mut chars = g.chars();
    let Some(first) = chars.next() else { return 0 };
    let mut w = rune_width(first);
    let first_pict = is_pictographic(first);
    let first_ri = is_regional(first);
    for c in chars {
        match c {
            '\u{FE0F}' => w = 2,
            '\u{FE0E}' if first_pict => w = 1,
            _ if first_ri && is_regional(c) => w = 2,
            _ => {}
        }
    }
    w
}

fn rune_width(c: char) -> usize {
    match c as u32 {
        0x2E3A => return 3,
        0x2E3B => return 4,
        _ => {}
    }
    if c == '\u{200D}' || c.is_control() {
        return 0;
    }
    if is_regional(c) {
        return 1;
    }
    c.width().unwrap_or(0)
}

#[inline]
fn is_regional(c: char) -> bool {
    (0x1F1E6..=0x1F1FF).contains(&(c as u32))
}

#[inline]
fn is_pictographic(c: char) -> bool {
    let u = c as u32;
    (0x2600..=0x27BF).contains(&u)
        || (0x1F000..=0x1FAFF).contains(&u)
        || (0x2190..=0x21FF).contains(&u)
        || (0x2300..=0x23FF).contains(&u)
        || (0x2B00..=0x2BFF).contains(&u)
        || u == 0xA9
        || u == 0xAE
}

/// uniseg.StringWidth.
pub(crate) fn string_width(s: &str) -> usize {
    s.graphemes(true).map(grapheme_width).sum()
}

pub(crate) fn is_blank(s: &str) -> bool {
    s.bytes().all(|b| b == b' ')
}

/// A letter, digit or space from a different key is the next keystroke, not the chord's output.
pub(crate) fn chord_char(r: char, key: &str) -> bool {
    let mut it = key.chars();
    if let (Some(k), None) = (it.next(), it.next()) {
        if r.to_lowercase().eq(k.to_lowercase()) {
            return true;
        }
    }
    let ascii = (r as u32) < 0x80 && (r == ' ' || r.is_alphabetic() || r.is_numeric());
    !ascii
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::real_ui;
    use caution_gfx::CmdKind;
    use std::cell::RefCell;

    #[test]
    fn widths() {
        assert_eq!(string_width("漢a"), 3);
        assert_eq!(string_width("é👩‍💻"), 3);
        assert_eq!(string_width("e\u{301}"), 1);
        assert_eq!(string_width("🇯🇵"), 2);
        assert_eq!(string_width("❤\u{FE0F}"), 2);
        assert!(chord_char('c', "c"));
        assert!(!chord_char('x', "c"));
        assert!(chord_char('å', "a"));
    }

    /// Go `termGrid(t)`.
    fn term_grid() -> (Ui, WidgetId) {
        let mut u = real_ui();
        let g = u.create(TermGrid::new());
        u.set_root(g);
        u.set_bounds(g, Rect::new(0.0, 0.0, 400.0, 100.0));
        u.with_widget(g, |w, cx| w.layout_children(cx, g));
        let (cols, rows) = u.downcast::<TermGrid>(g).unwrap().grid_size();
        assert!(cols >= 10 && rows >= 1, "grid {cols}x{rows}");
        (u, g)
    }

    fn paint(u: &mut Ui, g: WidgetId) -> DisplayList {
        let mut dl = DisplayList::new();
        u.with_widget(g, |w, cx| w.paint_self(cx, g, &mut dl));
        dl
    }

    fn fills(dl: &DisplayList, c: Color) -> Vec<Rect> {
        dl.cmds.iter().filter(|m| m.kind == CmdKind::Rect && m.color == c).map(|m| m.rect).collect()
    }

    fn run(x: i32, text: &str, cells: i32, bg: Color) -> TermRun {
        TermRun { x, text: Arc::from(text), cells, bg: Some(bg), ..Default::default() }
    }

    // termgrid_test.go TestWideCells
    #[test]
    fn wide_cells() {
        let (mut u, g) = term_grid();
        let (red, blue, green) = (caution_gfx::hex("#ff0000"), caution_gfx::hex("#0000ff"), caution_gfx::hex("#00ff00"));
        let cw = u
            .with::<TermGrid, _>(g, |t, cx| {
                t.set_line(0, vec![run(0, "漢a", 0, red), run(3, "é👩‍💻", 0, blue), run(6, "?", 2, green)]);
                t.cell(cx).0
            })
            .unwrap();
        let dl = paint(&mut u, g);
        let col = |c: i32| c as f32 * cw;
        let near = |a: f32, b: f32| (a - b).abs() < 1.0;
        for (name, c, s, e) in [("wide", red, 0, 3), ("combining and zwj", blue, 3, 6), ("cells", green, 6, 8)] {
            let rs = fills(&dl, c);
            assert!(
                rs.len() == 1 && near(rs[0].x, col(s)) && near(rs[0].x + rs[0].w, col(e)),
                "{name}: fills {rs:?}, want cols {s}..{e} (cw {cw})"
            );
        }
        let a = dl.cmds.iter().find(|m| m.kind == CmdKind::Text && &*m.text == "a").map(|m| m.x);
        assert!(a.is_some_and(|x| near(x, col(2))), "a drawn at {a:?}, want col 2");
    }

    // termgrid_test.go TestChordSwallow
    #[test]
    fn chord_swallow() {
        let (mut u, g) = term_grid();
        u.focus_widget(g);
        let got = Rc::new(RefCell::new(Vec::<String>::new()));
        let sink = got.clone();
        u.downcast_mut::<TermGrid>(g).unwrap().on_input = Some(Rc::new(move |_, v| {
            if let TermInput::Text { t, .. } = v {
                sink.borrow_mut().push(t)
            }
        }));
        u.key_down(&Key { name: "c".into(), ctrl: true, ..Default::default() });
        u.char_input('x');
        u.key_down(&Key { name: "a".into(), alt: true, ..Default::default() });
        u.char_input('å');
        assert_eq!(*got.borrow(), vec!["x".to_string()]);
    }

    // termgrid_test.go TestRowSeams
    #[test]
    fn row_seams() {
        let (mut u, g) = term_grid();
        let mut b = u.bounds(g);
        b.y = 0.3;
        u.set_bounds(g, b);
        let bg = caution_gfx::hex("#424449");
        let rows = u
            .with::<TermGrid, _>(g, |t, _| {
                t.pad = 6.25;
                for y in 0..t.rows as usize {
                    t.set_line(y, vec![run(0, "  ", 0, bg)]);
                }
                t.rows as usize
            })
            .unwrap();
        let dl = paint(&mut u, g);
        let fills: Vec<_> = dl.cmds.iter().filter(|m| m.kind == CmdKind::Rect && m.color == bg).collect();
        assert_eq!(fills.len(), rows);
        for (i, c) in fills.iter().enumerate() {
            assert!(c.crisp, "row {i} fill is antialiased");
            if i > 0 {
                assert_eq!(fills[i - 1].rect.y + fills[i - 1].rect.h, c.rect.y, "row {i} seam");
            }
        }
    }

    #[test]
    fn box_glyphs_are_geometry() {
        let (mut u, g) = term_grid();
        u.downcast_mut::<TermGrid>(g).unwrap().set_line(0, vec![TermRun { x: 0, text: Arc::from("ab─cd"), ..Default::default() }]);
        let dl = paint(&mut u, g);
        let texts: Vec<_> = dl.cmds.iter().filter(|m| m.kind == CmdKind::Text).map(|m| m.text.to_string()).collect();
        assert_eq!(texts, vec!["ab", "cd"]);
        assert!(dl.cmds.iter().any(|m| m.crisp && m.kind == CmdKind::Rect && m.rect.h <= 2.0));
    }

    #[test]
    fn paint_reuses_text() {
        let (mut u, g) = term_grid();
        u.downcast_mut::<TermGrid>(g).unwrap().set_line(0, vec![TermRun { x: 0, text: Arc::from("hello"), ..Default::default() }]);
        let a = paint(&mut u, g);
        let b = paint(&mut u, g);
        let ta = a.cmds.iter().find(|m| m.kind == CmdKind::Text).unwrap();
        let tb = b.cmds.iter().find(|m| m.kind == CmdKind::Text).unwrap();
        assert!(Arc::ptr_eq(&ta.text, &tb.text), "paint must not reallocate run text");
    }

    #[test]
    fn wheel_notches_and_mouse_cells() {
        let (mut u, g) = term_grid();
        let got = Rc::new(RefCell::new(Vec::<TermMouse>::new()));
        let sink = got.clone();
        let ch = u
            .with::<TermGrid, _>(g, |t, cx| {
                t.on_mouse = Some(Rc::new(move |_, m| sink.borrow_mut().push(m)));
                t.cell(cx).1
            })
            .unwrap();
        u.with_widget(g, |w, cx| {
            w.on_pointer_hover(cx, g, 30.0, 5.0);
            w.scroll_by(cx, g, ch * 0.6);
            w.scroll_by(cx, g, ch * 0.6);
        });
        let got = got.borrow();
        assert_eq!(got[0].kind, "motion");
        assert_eq!(got.len(), 2, "two partial wheel steps make one notch: {got:?}");
        assert_eq!((got[1].kind, got[1].dy), ("wheel", Some(1)));
    }

    #[test]
    fn caret_blinks_then_settles() {
        let (mut u, g) = term_grid();
        let t0 = Instant::now();
        u.set_clock(Some(t0));
        u.focus_widget(g);
        u.with::<TermGrid, _>(g, |t, cx| {
            t.caret = TermCursor { visible: true, blink: true, ..Default::default() };
            t.focused = true;
            t.touch(cx);
        });
        let on = |u: &Ui| u.downcast::<TermGrid>(g).unwrap().caret_on(u);
        assert!(on(&u));
        u.set_clock(Some(t0 + TF_BLINK + Duration::from_millis(1)));
        assert!(!on(&u));
        u.set_clock(Some(t0 + TF_BLINK_FOR));
        assert!(on(&u));
        assert_eq!(u.downcast::<TermGrid>(g).unwrap().blink_tick(&u, g), None);
    }
}
