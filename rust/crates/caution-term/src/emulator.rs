use std::num::NonZeroU16;

/// Snapshot storage is retained; comparing cells does not allocate on a frame.
/// Parsing/output growth can allocate, independently of presentation.
pub struct Emulator {
    parser: vt100::Parser<Events>,
    shown: Vec<vt100::Cell>,
    dirty: Vec<bool>,
    valid: bool,
    sequence: [u8; 128],
    sequence_len: usize,
    escape: bool,
}
fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n.max(1)).unwrap()
}
impl Emulator {
    pub fn new(cols: u16, rows: u16) -> Self {
        let parser =
            vt100::Parser::new_with_callbacks(nz(rows), nz(cols), 10_000, Events::default());
        let blank = parser.screen().cell(0, 0).unwrap().clone();
        Self {
            parser,
            shown: vec![blank; cols.max(1) as usize * rows.max(1) as usize],
            dirty: vec![true; rows.max(1) as usize],
            valid: false,
            sequence: [0; 128],
            sequence_len: 0,
            escape: false,
        }
    }
    pub fn feed(&mut self, bytes: &[u8]) {
        let mut i = 0;
        if self.sequence_len == 0 && !self.escape && !bytes.contains(&b'b') {
            let mut cut = bytes.len();
            while cut > 0 && bytes[cut - 1].is_ascii_digit() {
                cut -= 1;
            }
            let safe_end = if cut >= 2 && bytes[cut - 1] == b'[' && bytes[cut - 2] == 0x1b {
                cut - 2
            } else if bytes.last() == Some(&0x1b) {
                bytes.len() - 1
            } else {
                bytes.len()
            };
            if safe_end > 0 {
                self.parser.process(&bytes[..safe_end]);
                i = safe_end;
            }
        }
        while i < bytes.len() {
            if self.sequence_len == 0 && !self.escape {
                let next_esc = bytes[i..]
                    .iter()
                    .position(|&b| b == 0x1b)
                    .map(|p| i + p)
                    .unwrap_or(bytes.len());
                if next_esc > i {
                    self.parser.process(&bytes[i..next_esc]);
                    i = next_esc;
                    continue;
                }
            }
            let b = bytes[i];
            i += 1;
            if self.sequence_len > 0 {
                if self.sequence_len == self.sequence.len() {
                    self.parser.process(&self.sequence[..self.sequence_len]);
                    self.sequence_len = 0;
                } else {
                    self.sequence[self.sequence_len] = b;
                    self.sequence_len += 1;
                    if (0x40..=0x7e).contains(&b) {
                        let len = self.sequence_len;
                        let params = &self.sequence[1..len - 1];
                        if b == b'b' && params.iter().all(u8::is_ascii_digit) {
                            let n = params.iter().fold(0u32, |n, b| {
                                n.saturating_mul(10).saturating_add((b - b'0') as u32)
                            });
                            let n = n.max(1).min(self.screen().size().1.get() as u32);
                            use std::io::Write;
                            let mut buf = [0u8; 16];
                            let mut dst = &mut buf[..];
                            write!(dst, "[{n}b").unwrap();
                            let used = 16 - dst.len();
                            self.parser.process(&buf[..used]);
                        } else {
                            self.parser.process(&self.sequence[..len]);
                        }
                        self.sequence_len = 0;
                    }
                    continue;
                }
            }
            if self.escape && b == b'[' {
                self.sequence[0] = b;
                self.sequence_len = 1;
                self.escape = false;
                continue;
            }
            self.escape = b == 0x1b;
            self.parser.process(&[b]);
        }
    }
    pub fn events(&self) -> &Events {
        self.parser.callbacks()
    }
    pub fn events_mut(&mut self) -> &mut Events {
        self.parser.callbacks_mut()
    }
    pub fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.parser.set_size(nz(rows), nz(cols));
        self.shown.resize(
            cols.max(1) as usize * rows.max(1) as usize,
            self.parser.screen().cell(0, 0).unwrap().clone(),
        );
        self.dirty.resize(rows.max(1) as usize, true);
        self.valid = false;
    }
    pub fn scroll(&mut self, lines: isize) {
        if self.screen().alternate_screen() {
            return;
        }
        let offset = self.screen().scrollback().saturating_add_signed(lines);
        self.parser.screen_mut().set_scrollback(offset);
    }
    pub fn invalidate(&mut self) {
        self.valid = false;
    }
    pub fn top(&self) -> usize {
        if self.screen().alternate_screen() {
            0
        } else {
            self.screen()
                .scrollback_len()
                .saturating_sub(self.screen().scrollback())
        }
    }
    /// Visit all absolute rows in nonoverlapping viewports without copying the screen.
    pub fn with_absolute_screen(&mut self, mut f: impl FnMut(&vt100::Screen, usize)) {
        let offset = self.screen().scrollback();
        let total = if self.screen().alternate_screen() {
            0
        } else {
            self.screen().scrollback_len()
        };
        let height = self.screen().size().0.get() as usize;
        let mut base = 0;
        loop {
            self.parser
                .screen_mut()
                .set_scrollback(total.saturating_sub(base));
            f(self.screen(), base);
            if base + height >= total + height {
                break;
            }
            base = (base + height).min(total);
        }
        self.parser.screen_mut().set_scrollback(offset);
    }
    pub fn clear_scrollback(&mut self) {
        self.parser.screen_mut().clear_scrollback();
    }
    /// Calls `row` only for damaged rows, including rows becoming blank.
    /// The callback must consume borrowed cells before returning.
    pub fn render(&mut self, mut row: impl FnMut(u16, &vt100::Screen)) {
        let screen = self.parser.screen();
        let (rows, cols) = screen.size();
        for y in 0..rows.get() {
            let mut changed = !self.valid;
            for x in 0..cols.get() {
                let i = y as usize * cols.get() as usize + x as usize;
                let cell = screen.cell(y, x).unwrap();
                if self.shown[i] != *cell {
                    self.shown[i].clone_from(cell);
                    changed = true;
                }
            }
            self.dirty[y as usize] = changed;
            if changed {
                row(y, screen);
            }
        }
        self.valid = true;
    }
    pub fn paste(&self, text: &str, out: &mut Vec<u8>) {
        out.clear();
        if self.screen().bracketed_paste() {
            out.extend_from_slice(b"\x1b[200~");
        }
        out.extend(text.bytes().filter(|b| *b != 0x1b));
        if self.screen().bracketed_paste() {
            out.extend_from_slice(b"\x1b[201~");
        }
    }
}

pub const PALETTE: [&str; 16] = [
    "#1d1f21", "#cc6666", "#b5bd68", "#f0c674", "#81a2be", "#b294bb", "#8abeb7", "#c5c8c6",
    "#666666", "#d54e53", "#b9ca4a", "#e7c547", "#7aa6da", "#c397d8", "#70c0b1", "#eaeaea",
];

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incremental_damage() {
        let mut e = Emulator::new(8, 3);
        let mut changed = Vec::new();
        e.render(|y, _| changed.push(y));
        assert_eq!(changed, [0, 1, 2]);
        changed.clear();
        e.render(|y, _| changed.push(y));
        assert!(changed.is_empty());
        e.feed(b"\x1b[2;1Hhi");
        e.render(|y, _| changed.push(y));
        assert_eq!(changed, [1]);
        changed.clear();
        e.feed(b"\x1b[2K");
        e.render(|y, _| changed.push(y));
        assert_eq!(changed, [1]);
    }
    #[test]
    fn chunked_utf8_and_alt_screen() {
        let mut e = Emulator::new(10, 3);
        for b in "a界e\u{301}".as_bytes() {
            e.feed(&[*b]);
        }
        assert_eq!(e.screen().cell(0, 1).unwrap().contents(), "界");
        assert!(e.screen().cell(0, 2).unwrap().is_wide_continuation());
        e.feed(b"\x1b[?1049hother\x1b[?1049l");
        assert!(e.screen().contents().starts_with("a界"));
    }
    #[test]
    fn paste_is_sanitized() {
        let mut e = Emulator::new(10, 3);
        e.feed(b"\x1b[?2004h");
        let mut out = Vec::new();
        e.paste("a\x1bb", &mut out);
        assert_eq!(out, b"\x1b[200~ab\x1b[201~");
    }
    #[test]
    fn scroll_and_clear() {
        let mut e = Emulator::new(10, 2);
        e.feed(b"one\r\ntwo\r\nthree");
        e.scroll(1);
        assert!(e.screen().contents().starts_with("one"));
        e.clear_scrollback();
        assert_eq!(e.screen().scrollback_len(), 0);
    }
}

#[derive(Default)]
pub struct Events {
    pub title: String,
    pub clipboard: Option<String>,
    pub app_background: String,
    pub replies: Vec<u8>,
}
impl vt100::Callbacks for Events {
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.title.clear();
        self.title.push_str(&String::from_utf8_lossy(title));
    }
    fn copy_to_clipboard(&mut self, _: &mut vt100::Screen, _: &[u8], data: &[u8]) {
        use base64::Engine;
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) {
            self.clipboard = Some(String::from_utf8_lossy(&bytes).into_owned());
        }
    }
    fn unhandled_osc(&mut self, _: &mut vt100::Screen, p: &[&[u8]]) {
        if p.first() == Some(&b"111".as_slice()) {
            self.app_background.clear();
        }
        if p.first() == Some(&b"11".as_slice()) {
            if let Some(c) = p.get(1).and_then(|b| std::str::from_utf8(b).ok()) {
                if let Some((r, g, b)) = parse_xcolor(c) {
                    self.app_background = format!("#{r:02x}{g:02x}{b:02x}");
                }
            }
        }
    }
    fn unhandled_csi(
        &mut self,
        s: &mut vt100::Screen,
        i1: Option<u8>,
        _: Option<u8>,
        p: &[&[u16]],
        c: char,
    ) {
        use std::io::Write;
        let n = p.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (i1, c, n) {
            (None, 'n', 5) => self.replies.extend_from_slice(b"\x1b[0n"),
            (None, 'n', 6) => {
                let (y, x) = s.cursor_position();
                let _ = write!(self.replies, "\x1b[{};{}R", y + 1, x + 1);
            }
            (None, 'c', 0) => self.replies.extend_from_slice(b"\x1b[?1;2c"),
            _ => {}
        }
    }
}

/// Parses X11 color specifications accepted by OSC 11 (`#rgb`, `#rrggbb`,
/// `#rrrgggbbb`, `#rrrrggggbbbb`, and `rgb:r/g/b`), matching `ansi.XParseColor`.
fn parse_xcolor(s: &str) -> Option<(u8, u8, u8)> {
    let channel = |hex: &str| -> Option<u8> {
        let v = u16::from_str_radix(hex, 16).ok()?;
        match hex.len() {
            1 => Some((v as u8) * 0x11),
            2 => Some(v as u8),
            3 => Some((v >> 4) as u8),
            4 => Some((v >> 8) as u8),
            _ => None,
        }
    };
    if let Some(hex) = s.strip_prefix('#') {
        if !hex.is_ascii() || hex.is_empty() || hex.len() % 3 != 0 || hex.len() > 12 {
            return None;
        }
        let n = hex.len() / 3;
        return Some((
            channel(&hex[..n])?,
            channel(&hex[n..2 * n])?,
            channel(&hex[2 * n..])?,
        ));
    }
    if let Some(rest) = s.strip_prefix("rgb:") {
        let mut parts = rest.split('/');
        let (r, g, b) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        return Some((channel(r)?, channel(g)?, channel(b)?));
    }
    None
}
