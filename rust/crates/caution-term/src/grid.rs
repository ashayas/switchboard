//! SDK-independent TermGrid frame builder: the Go `render`, `line`, `onFrame`
//! and `mostCommon` from cterm render.go, over retained buffers.
//!
//! Colours stay packed `0xRRGGBB` until the SDK sink formats changed rows into
//! `caution::TermRun`. Rows, runs and run text reuse their capacity, so a frame
//! with unchanged or same-sized content allocates nothing.
use crate::{
    selection::{Pos, Selection},
    Emulator,
};

/// cterm view.go `selectionBg`.
pub const SELECTION_BG: u32 = 0x3e4f6a;

/// One TermRun. `fg`/`bg` are `None` when they equal the grid's default
/// foreground or the frame colour (Go sends those as `""`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Run {
    pub x: u16,
    pub text: String,
    pub fg: Option<u32>,
    pub bg: Option<u32>,
    pub bold: bool,
    pub italic: bool,
    pub under: bool,
}

/// A row of runs whose slots (and their strings) are reused between frames.
#[derive(Debug, Default)]
pub struct Row {
    runs: Vec<Run>,
    len: usize,
}
impl Row {
    pub fn runs(&self) -> &[Run] {
        &self.runs[..self.len]
    }
    fn clear(&mut self) {
        self.len = 0;
    }
    fn push(&mut self) -> &mut Run {
        if self.len == self.runs.len() {
            self.runs.push(Run::default());
        }
        let r = &mut self.runs[self.len];
        self.len += 1;
        r.text.clear();
        r
    }
    fn copy_from(&mut self, src: &Row) {
        self.clear();
        for r in src.runs() {
            let o = self.push();
            o.x = r.x;
            o.text.push_str(&r.text);
            o.fg = r.fg;
            o.bg = r.bg;
            o.bold = r.bold;
            o.italic = r.italic;
            o.under = r.under;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Shape {
    #[default]
    Block,
    Bar,
    Underline,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub x: u16,
    pub y: u16,
    pub visible: bool,
    pub blink: bool,
    pub shape: Shape,
    pub ch: String,
    pub fg: u32,
    pub bg: u32,
}

#[derive(Debug)]
pub struct Grid {
    fg: u32,
    bg: u32,
    frame: u32,
    app_bg: Option<u32>,
    last_sb: usize,
    last_sel: Option<(Pos, Pos)>,
    last_top: usize,
    lines: Vec<Row>,
    dirty: Vec<bool>,
    shown: Vec<Row>,
    has_shown: Vec<bool>,
    scratch: Row,
    area: Vec<(u32, usize)>,
    changed: Vec<u16>,
    removed: Vec<u16>,
    frame_changed: bool,
    cursor: Cursor,
    prev_cursor: Cursor,
    has_cursor: bool,
    cursor_changed: bool,
}

/// Parses `#rrggbb` (or `rrggbb`); anything else is black, like Go `hexColor`.
pub fn parse_hex(s: &str) -> u32 {
    let s = s.strip_prefix('#').unwrap_or(s);
    if s.len() >= 6 && s.is_char_boundary(6) {
        u32::from_str_radix(&s[..6], 16).unwrap_or(0)
    } else {
        0
    }
}

/// Appends `#rrggbb` without allocating once `out` has capacity.
pub fn write_hex(c: u32, out: &mut String) {
    const D: &[u8; 16] = b"0123456789abcdef";
    out.push('#');
    for shift in (0..24).step_by(4).rev() {
        out.push(D[(c >> shift & 0xf) as usize] as char);
    }
}

pub fn hex(c: u32) -> String {
    let mut s = String::with_capacity(7);
    write_hex(c, &mut s);
    s
}

/// x/vt indexed colours with cterm's 16-colour palette.
pub fn resolve(c: vt100::Color, default: u32) -> u32 {
    match c {
        vt100::Color::Default => default,
        vt100::Color::Rgb(r, g, b) => (r as u32) << 16 | (g as u32) << 8 | b as u32,
        vt100::Color::Idx(n) if n < 16 => parse_hex(crate::emulator::PALETTE[n as usize]),
        vt100::Color::Idx(n) if n < 232 => {
            let n = n - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v as u32 };
            level(n / 36) << 16 | level(n / 6 % 6) << 8 | level(n % 6)
        }
        vt100::Color::Idx(n) => (8 + (n as u32 - 232) * 10) * 0x010101,
    }
}

/// Go `(*Term).colors`: defaults, then reverse video.
pub fn colors(c: &vt100::Cell, fg: u32, bg: u32) -> (u32, u32) {
    let f = resolve(c.fgcolor(), fg);
    let b = resolve(c.bgcolor(), bg);
    if c.inverse() {
        (b, f)
    } else {
        (f, b)
    }
}

impl Grid {
    pub fn new(fg: &str, bg: &str) -> Self {
        let bg = parse_hex(bg);
        Self {
            fg: parse_hex(fg),
            bg,
            frame: bg,
            app_bg: None,
            last_sb: 0,
            last_sel: None,
            last_top: 0,
            lines: Vec::new(),
            dirty: Vec::new(),
            shown: Vec::new(),
            has_shown: Vec::new(),
            scratch: Row::default(),
            area: Vec::with_capacity(16),
            changed: Vec::new(),
            removed: Vec::new(),
            frame_changed: false,
            cursor: Cursor::default(),
            prev_cursor: Cursor::default(),
            has_cursor: false,
            cursor_changed: false,
        }
    }
    pub fn fg(&self) -> u32 {
        self.fg
    }
    pub fn frame(&self) -> u32 {
        self.frame
    }
    /// Forget what the client shows (Go `clear(t.shown)` and the restart reset).
    pub fn forget(&mut self, emu: Option<&mut Emulator>) {
        self.has_shown.iter_mut().for_each(|s| *s = false);
        self.has_cursor = false;
        self.last_sb = 0;
        self.last_sel = None;
        self.app_bg = None;
        if let Some(e) = emu {
            e.invalidate();
        }
    }
    /// Builds one frame. Afterwards `changed()`, `removed()`, `frame_changed()`
    /// and `cursor()` describe what to send.
    pub fn render(&mut self, emu: &mut Emulator, sel: &Selection) {
        let alt = emu.screen().alternate_screen();
        let sb = if alt { 0 } else { emu.screen().scrollback_len() };
        if emu.screen().scrollback() > 0 && sb > self.last_sb {
            emu.scroll((sb - self.last_sb) as isize);
        }
        self.last_sb = sb;
        let app = &emu.events().app_background;
        let app_bg = (!app.is_empty()).then(|| parse_hex(app));
        if app_bg != self.app_bg {
            self.app_bg = app_bg;
            emu.invalidate();
        }
        let (h, w) = emu.screen().size();
        let (h, w) = (h.get() as usize, w.get());
        if self.lines.len() < h {
            self.lines.resize_with(h, Row::default);
            self.dirty.resize(h, false);
        }
        if self.shown.len() < h {
            self.shown.resize_with(h, Row::default);
            self.has_shown.resize(h, false);
        }
        let top = emu.top();
        let sel_bounds = sel.on.then(|| sel.bounds());
        if sel_bounds != self.last_sel || (sel_bounds.is_some() && top != self.last_top) {
            self.last_sel = sel_bounds;
            emu.invalidate();
        }
        self.last_top = top;
        let fg = self.fg;
        let bg = app_bg.unwrap_or(self.bg);
        let (lines, dirty) = (&mut self.lines, &mut self.dirty);
        dirty.iter_mut().for_each(|d| *d = false);
        emu.render(|y, screen| {
            dirty[y as usize] = true;
            line(&mut lines[y as usize], screen, y, w, top, sel, fg, bg);
        });
        self.area.clear();
        for row in &self.lines[..h] {
            for r in row.runs() {
                let bg = r.bg.unwrap_or(bg);
                let n = r.text.chars().count();
                match self.area.iter_mut().find(|(c, _)| *c == bg) {
                    Some((_, v)) => *v += n,
                    None => self.area.push((bg, n)),
                }
            }
        }
        let frame = app_bg.unwrap_or_else(|| most_common(&self.area, bg));
        self.frame_changed = frame != self.frame;
        if self.frame_changed {
            self.frame = frame;
            self.has_shown.iter_mut().for_each(|s| *s = false);
        }
        self.changed.clear();
        for y in 0..h {
            if !self.dirty[y] && self.has_shown[y] {
                continue;
            }
            on_frame(&mut self.scratch, &self.lines[y], fg, frame);
            if !self.has_shown[y] || self.shown[y].runs() != self.scratch.runs() {
                self.shown[y].copy_from(&self.scratch);
                self.has_shown[y] = true;
                self.changed.push(y as u16);
            }
        }
        self.removed.clear();
        for y in h..self.has_shown.len() {
            if std::mem::take(&mut self.has_shown[y]) {
                self.removed.push(y as u16);
            }
        }
        let s = emu.screen();
        let (y, x) = s.cursor_position();
        use vt100::CursorStyle as C;
        let style = s.cursor_style();
        let c = &mut self.cursor;
        c.x = x;
        c.y = y;
        c.visible = !s.hide_cursor() && s.scrollback() == 0;
        c.shape = match style {
            C::BlinkUnderline | C::SteadyUnderline => Shape::Underline,
            C::BlinkVerticalBar | C::SteadyVerticalBar => Shape::Bar,
            _ => Shape::Block,
        };
        c.blink = matches!(
            style,
            C::Default | C::BlinkBlock | C::BlinkUnderline | C::BlinkVerticalBar
        );
        c.ch.clear();
        (c.fg, c.bg) = (fg, bg);
        if let Some(cell) = s.cell(y, x) {
            c.ch.push_str(cell.contents());
            (c.fg, c.bg) = colors(cell, fg, bg);
        }
        self.cursor_changed = !self.has_cursor || self.cursor != self.prev_cursor;
        if self.cursor_changed {
            self.prev_cursor.x = self.cursor.x;
            self.prev_cursor.y = self.cursor.y;
            self.prev_cursor.visible = self.cursor.visible;
            self.prev_cursor.blink = self.cursor.blink;
            self.prev_cursor.shape = self.cursor.shape;
            self.prev_cursor.ch.clear();
            self.prev_cursor.ch.push_str(&self.cursor.ch);
            self.prev_cursor.fg = self.cursor.fg;
            self.prev_cursor.bg = self.cursor.bg;
            self.has_cursor = true;
        }
    }
    /// Rows whose runs differ from what the client shows, after `render`.
    pub fn changed(&self) -> impl ExactSizeIterator<Item = (u16, &[Run])> + '_ {
        self.changed.iter().map(|&y| (y, self.shown[y as usize].runs()))
    }
    /// Rows beyond the new height that the client still shows (sent empty).
    pub fn removed(&self) -> &[u16] {
        &self.removed
    }
    pub fn frame_changed(&self) -> bool {
        self.frame_changed
    }
    pub fn cursor_changed(&self) -> bool {
        self.cursor_changed
    }
    pub fn cursor(&self) -> &Cursor {
        &self.cursor
    }
}

#[allow(clippy::too_many_arguments)]
fn line(
    out: &mut Row,
    s: &vt100::Screen,
    y: u16,
    w: u16,
    top: usize,
    sel: &Selection,
    fg: u32,
    bg: u32,
) {
    out.clear();
    let row = top + y as usize;
    for x in 0..w {
        let Some(c) = s.cell(y, x) else { continue };
        if x > 0 && c.is_wide_continuation() {
            continue;
        }
        let text = if c.has_contents() { c.contents() } else { " " };
        let (f, mut b) = colors(c, fg, bg);
        if sel.contains(Pos { row, col: x }) {
            b = SELECTION_BG;
        }
        let (bold, italic, under) = (c.bold(), c.italic(), c.underline());
        let ascii = text.len() == 1 && text.as_bytes()[0] < 0x80 && !c.is_wide();
        if ascii && out.len > 0 {
            let last = &mut out.runs[out.len - 1];
            if last.x as usize + last.text.len() == x as usize
                && last.text.is_ascii()
                && last.fg == Some(f)
                && last.bg == Some(b)
                && (last.bold, last.italic, last.under) == (bold, italic, under)
            {
                last.text.push_str(text);
                continue;
            }
        }
        let r = out.push();
        r.x = x;
        r.text.push_str(text);
        r.fg = Some(f);
        r.bg = Some(b);
        r.bold = bold;
        r.italic = italic;
        r.under = under;
    }
}

fn on_frame(out: &mut Row, line: &Row, fg: u32, frame: u32) {
    out.clear();
    for r in line.runs() {
        let bg = r.bg.filter(|&b| b != frame);
        if bg.is_none() && !r.under && r.text.trim_start_matches(' ').is_empty() {
            continue;
        }
        let o = out.push();
        o.x = r.x;
        o.text.push_str(&r.text);
        o.fg = r.fg.filter(|&f| f != fg);
        o.bg = bg;
        o.bold = r.bold;
        o.italic = r.italic;
        o.under = r.under;
    }
}

/// Go `mostCommon`: largest area, ties to the smaller hex string.
fn most_common(area: &[(u32, usize)], fallback: u32) -> u32 {
    let mut best = (fallback, 0);
    let mut first = true;
    for &(c, n) in area {
        if first || n > best.1 || n == best.1 && c < best.0 {
            best = (c, n);
            first = false;
        }
    }
    best.0
}

#[cfg(test)]
mod tests {
    use super::*;
    fn runs(g: &Grid) -> Vec<(u16, Vec<Run>)> {
        g.changed().map(|(y, r)| (y, r.to_vec())).collect()
    }
    fn run(x: u16, text: &str) -> Run {
        Run {
            x,
            text: text.into(),
            ..Run::default()
        }
    }
    #[test]
    fn groups_like_go_and_drops_blank_frame_runs() {
        let mut e = Emulator::new(12, 3);
        let mut g = Grid::new("#ffffff", "#282c34");
        let sel = Selection::default();
        e.feed(b"a b\x1b[1mB\x1b[0m\x1b[31mr");
        g.render(&mut e, &sel);
        assert!(!g.frame_changed());
        assert_eq!(
            runs(&g),
            [(
                0,
                vec![
                    run(0, "a b"),
                    Run {
                        bold: true,
                        ..run(3, "B")
                    },
                    Run {
                        fg: Some(0xcc6666),
                        ..run(4, "r")
                    },
                ]
            ),
            (1, vec![]),
            (2, vec![])]
        );
        g.render(&mut e, &sel);
        assert_eq!(g.changed().len(), 0);
        e.feed(b"\x1b[0m\x1b[2;1H\x1b[4m  \x1b[0m");
        g.render(&mut e, &sel);
        assert_eq!(
            runs(&g),
            [(
                1,
                vec![Run {
                    under: true,
                    ..run(0, "  ")
                }]
            )]
        );
    }
    #[test]
    fn frame_follows_most_common_background_and_osc11() {
        let mut e = Emulator::new(4, 2);
        let mut g = Grid::new("#ffffff", "#282c34");
        let sel = Selection::default();
        e.feed(b"\x1b[44m\x1b[2J");
        g.render(&mut e, &sel);
        assert!(g.frame_changed());
        assert_eq!(g.frame(), 0x81a2be);
        // every row is resent against the new frame; blank rows are empty
        assert_eq!(g.changed().len(), 2);
        assert!(g.changed().all(|(_, r)| r.is_empty()));
        e.feed(b"\x1b]11;#102030\x07");
        g.render(&mut e, &sel);
        assert_eq!(g.frame(), 0x102030);
    }
    #[test]
    fn selection_and_removed_rows() {
        let mut e = Emulator::new(6, 3);
        let mut g = Grid::new("#ffffff", "#282c34");
        let mut sel = Selection::default();
        e.feed(b"abc");
        g.render(&mut e, &sel);
        sel.press(Pos { row: 0, col: 1 }, 1);
        sel.drag(Pos { row: 0, col: 2 });
        e.invalidate();
        g.render(&mut e, &sel);
        assert_eq!(
            runs(&g),
            [(
                0,
                vec![
                    run(0, "a"),
                    Run {
                        bg: Some(SELECTION_BG),
                        ..run(1, "bc")
                    }
                ]
            )]
        );
        e.feed(b"\r\nx\r\ny");
        g.render(&mut e, &sel);
        e.resize(6, 1);
        g.render(&mut e, &sel);
        assert_eq!(g.removed(), [1, 2]);
    }
    #[test]
    fn cursor_matches_go() {
        let mut e = Emulator::new(6, 2);
        let mut g = Grid::new("#ffffff", "#282c34");
        e.feed(b"ab\x1b[1;1H\x1b[6 q\x1b[7m");
        g.render(&mut e, &Selection::default());
        let c = g.cursor();
        assert_eq!((c.x, c.y, c.ch.as_str()), (0, 0, "a"));
        assert_eq!((c.shape, c.blink, c.visible), (Shape::Bar, false, true));
        assert_eq!((c.fg, c.bg), (0xffffff, 0x282c34));
        assert_eq!(hex(0x0a0b0c), "#0a0b0c");
    }
}
