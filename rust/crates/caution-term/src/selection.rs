//! Inclusive selection coordinates are absolute scrollback rows, as in cterm.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub row: usize,
    pub col: u16,
}
#[derive(Default, Debug)]
pub struct Selection {
    pub anchor: Pos,
    pub head: Pos,
    pub on: bool,
    dragging: bool,
    unit: i32,
}
impl Selection {
    pub fn bounds(&self) -> (Pos, Pos) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }
    pub fn contains(&self, p: Pos) -> bool {
        let (a, b) = self.bounds();
        self.on && a <= p && p <= b
    }
    pub fn press(&mut self, p: Pos, count: i32) {
        *self = Self {
            anchor: p,
            head: p,
            on: count > 1,
            dragging: true,
            unit: count.max(1),
        };
    }
    pub fn drag(&mut self, p: Pos) {
        if self.dragging {
            self.head = p;
            self.on = self.unit > 1 || self.head != self.anchor;
        }
    }
    pub fn release(&mut self) {
        self.dragging = false;
    }
    pub fn is_dragging(&self) -> bool {
        self.dragging
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    /// `cell` addresses absolute rows. Use Emulator::with_absolute_screen for history.
    pub fn extend<'a>(&mut self, width: u16, mut cell: impl FnMut(Pos) -> Option<&'a vt100::Cell>) {
        if !self.on || self.unit < 2 || width == 0 {
            return;
        }
        let (mut a, mut b) = self.bounds();
        if self.unit > 2 {
            a.col = 0;
            b.col = width - 1;
        } else {
            let word = |s: &str| {
                !s.is_empty() && s != " " && !s.chars().any(|c| "\"'`()[]{}<>|,;".contains(c))
            };
            if cell(a).is_some_and(|c| word(c.contents())) {
                while a.col > 0
                    && cell(Pos {
                        col: a.col - 1,
                        ..a
                    })
                    .is_some_and(|c| word(c.contents()))
                {
                    a.col -= 1;
                }
            }
            if cell(b).is_some_and(|c| word(c.contents())) {
                while b.col + 1 < width
                    && cell(Pos {
                        col: b.col + 1,
                        ..b
                    })
                    .is_some_and(|c| word(c.contents()))
                {
                    b.col += 1;
                }
            }
        }
        if self.head < self.anchor {
            self.head = a;
            self.anchor = b;
        } else {
            self.anchor = a;
            self.head = b;
        }
    }
    pub fn selected_text(&self, emu: &mut crate::Emulator) -> String {
        if !self.on {
            return String::new();
        }
        let (a, b) = self.bounds();
        let mut out = String::new();
        let mut next_row = a.row;
        let mut wrote_row = false;
        emu.with_absolute_screen(|s, base| {
            let width = s.size().1.get();
            for row in next_row.max(base)..=b.row {
                let Some(y) = row.checked_sub(base).and_then(|v| u16::try_from(v).ok()) else {
                    continue;
                };
                if y >= s.size().0.get() {
                    continue;
                }
                if wrote_row {
                    out.push('\n');
                }
                wrote_row = true;
                next_row = row + 1;
                let start = out.len();
                for x in (if row == a.row { a.col } else { 0 })..=(if row == b.row {
                    b.col.min(width - 1)
                } else {
                    width - 1
                }) {
                    if let Some(c) = s.cell(y, x) {
                        if c.is_wide_continuation() {
                            continue;
                        }
                        if c.has_contents() {
                            out.push_str(c.contents());
                        } else {
                            out.push(' ');
                        }
                    }
                }
                while out.len() > start && out.ends_with(' ') {
                    out.pop();
                }
            }
        });
        out
    }
}
