//! Port of diffview.go: virtualized diff viewer with line numbers, horizontal/vertical
//! scrolling, selection drag, hunk actions, and embedded note cards + scrollbar rail.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use caution::{glass, label, panel, px, rich_text, Node, Span, A};
use sb_core::DiffLine;

use crate::measure::{expand_tabs, icon, text_w};
use crate::note_card::{spans_w, NoteCard, NOTE_TICK_H};
use crate::notes_view::{note_spans, IC_NOTE};
use crate::view::fill;

pub const DIFF_ROW_H: f64 = 18.0;
pub const DIFF_FONT: f64 = 12.0;
pub const DIFF_CHAR_W: f64 = DIFF_FONT * 0.6;
pub const DIFF_PAD_L: f64 = 8.0;
pub const DIFF_BAR_W: f64 = 6.0;
pub const DIFF_SEAM: f64 = 1.0;
pub const ACT_GAP: &str = "    ";

#[derive(Clone)]
pub struct DiffRow {
    pub box_: Node,
    pub old_cell: Node,
    pub new_cell: Node,
    pub old: Node,
    pub new: Node,
    pub sign: Node,
    pub text: Node,
    pub mark: Node,
    pub flag: Node,
    pub act: Node,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NoteSpot {
    pub id: String,
    pub text: String,
    pub side: String,
    pub from: i32,
    pub after: i32,
}

#[derive(Clone)]
pub struct RowAction {
    pub label: String,
    pub run: Rc<dyn Fn()>,
}

impl std::fmt::Debug for RowAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RowAction")
            .field("label", &self.label)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowRef {
    pub src: i32,
    pub spot: i32,
}

pub type DiffViewRef = Rc<RefCell<DiffView>>;

pub struct DiffView {
    pub(crate) me: Weak<RefCell<DiffView>>,
    pub node: Node,
    pub rows_box: Node,
    pub thumb: Node,
    pub glass: Node,
    pub rows: Vec<DiffRow>,
    pub src: Vec<DiffLine>,
    pub lines: Vec<DiffLine>,
    pub refs: Vec<RowRef>,
    pub spots: Vec<NoteSpot>,
    pub marked: Vec<bool>,
    pub starts: Vec<bool>,
    pub cards: Vec<NoteCard>,
    pub card_box: Option<Node>,
    pub rail: Option<Node>,
    pub rail_at: [f64; 3],
    pub wrap_w: f64,
    pub sel: [i32; 2],
    pub dragging: bool,
    pub grow: bool,
    pub focus: String,
    pub hunk_notes: HashMap<usize, usize>,
    pub foot: String,
    pub num_w: f64,
    pub w: f64,
    pub h: f64,
    pub top: f64,
    pub col: i32,
    pub widest: usize,
    pub measure: Option<Rc<dyn Fn() -> (f64, f64)>>,
    pub actions: Option<Rc<dyn Fn(usize) -> Vec<RowAction>>>,
    pub on_dismiss: Option<Rc<dyn Fn(&str)>>,
    pub on_tick: Option<Rc<dyn Fn(&str)>>,
    pub on_link: Option<Rc<dyn Fn(&str)>>,
    pub on_select: Option<Rc<dyn Fn(Vec<DiffLine>)>>,
    pub laid: [f64; 3],
}

impl DiffView {
    /// Port of Go `newDiffView()`.
    pub fn new() -> DiffViewRef {
        Rc::new_cyclic(|me| {
            let rows_box = panel().anchor(A {
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                ..A::default()
            });
            let thumb = panel().w(DIFF_BAR_W).radius(3.0).bg("$edge");
            let w_wheel = me.clone();
            let g = attach_pointer(
                me.clone(),
                glass()
                    .anchor(fill())
                    .on_wheel(move |_, _, dx, dy| {
                        if let Some(dv) = w_wheel.upgrade() {
                            dv.borrow_mut().scroll_by(dx, dy);
                        }
                    }),
            );
            let node = panel()
                .bg("$codeBg")
                .clips()
                .kids([rows_box.clone(), g.clone(), thumb.clone()]);
            RefCell::new(DiffView {
                me: me.clone(),
                node,
                rows_box,
                thumb,
                glass: g,
                rows: Vec::new(),
                src: Vec::new(),
                lines: Vec::new(),
                refs: Vec::new(),
                spots: Vec::new(),
                marked: Vec::new(),
                starts: Vec::new(),
                cards: Vec::new(),
                card_box: None,
                rail: None,
                rail_at: [0.0; 3],
                wrap_w: 0.0,
                sel: [-1, -1],
                dragging: false,
                grow: false,
                focus: String::new(),
                hunk_notes: HashMap::new(),
                foot: String::new(),
                num_w: 0.0,
                w: 0.0,
                h: 0.0,
                top: 0.0,
                col: 0,
                widest: 0,
                measure: None,
                actions: None,
                on_dismiss: None,
                on_tick: None,
                on_link: None,
                on_select: None,
                laid: [0.0; 3],
            })
        })
    }

    /// Port of Go `(d *diffView) still()`: replaces the glass without wheel scrolling (inline diffs).
    pub fn still(&mut self) {
        self.glass.remove();
        self.glass = attach_pointer(self.me.clone(), glass().anchor(fill()));
        self.node.add(self.glass.clone());
    }

    /// Port of Go `(d *diffView) setLines(lines, foot)`.
    pub fn set_lines(&mut self, lines: Vec<DiffLine>, foot: impl Into<String>) {
        self.src = lines;
        self.foot = foot.into();
        self.spots.clear();
        self.focus.clear();
        self.top = 0.0;
        self.col = 0;
        self.sel = [-1, -1];
        self.dragging = false;
        let mut most: i64 = 0;
        self.widest = 0;
        for l in &self.src {
            most = most.max(l.old).max(l.new);
            self.widest = self.widest.max(expand_tabs(&l.text).chars().count());
        }
        self.num_w = if most == 0 {
            0.0
        } else {
            (most.max(99).to_string().len() as f64) * DIFF_CHAR_W + 12.0
        };
        self.expand();
        self.bind();
    }

    /// Port of Go `(d *diffView) setNotes(spots)`.
    pub fn set_notes(&mut self, spots: Vec<NoteSpot>) {
        self.spots = spots;
        self.sel = [-1, -1];
        self.dragging = false;
        if !self.spots.is_empty() && self.card_box.is_none() {
            let cb = panel().anchor(fill());
            let rail = panel().w(NOTE_TICK_H).anchor(A {
                right: px(0.0),
                top: px(0.0),
                bottom: px(0.0),
                ..A::default()
            });
            self.node.insert(1, cb.clone());
            self.node.add(rail.clone());
            self.card_box = Some(cb);
            self.rail = Some(rail);
        }
        self.expand();
        self.bind();
    }

    /// Port of Go `(d *diffView) expand()`.
    pub fn expand(&mut self) {
        self.wrap_w = self.card_w();
        self.cards.clear();
        self.rail_at = [0.0; 3];
        self.marked = vec![false; self.src.len()];
        self.starts = vec![false; self.src.len()];
        let mut after: HashMap<usize, Vec<usize>> = HashMap::new();
        for (k, sp) in self.spots.iter().enumerate() {
            if sp.after >= 0 {
                let lo = sp.from.max(0) as usize;
                let hi = (sp.after as usize).min(self.src.len().saturating_sub(1));
                if !self.src.is_empty() && lo <= hi {
                    for i in lo..=hi {
                        self.marked[i] = true;
                    }
                }
                if sp.from >= 0 && (sp.from as usize) < self.src.len() {
                    self.starts[sp.from as usize] = true;
                }
                after.entry(sp.after as usize).or_default().push(k);
            }
        }
        self.hunk_notes.clear();
        let mut head: Option<usize> = None;
        for (i, l) in self.src.iter().enumerate() {
            if l.kind == b'@' {
                head = Some(i);
            }
            if let Some(h) = head {
                let count = after.get(&i).map_or(0, Vec::len);
                if count > 0 {
                    *self.hunk_notes.entry(h).or_default() += count;
                }
            }
        }
        let cap = self.src.len() + 2 * self.spots.len();
        self.lines = Vec::with_capacity(cap);
        self.refs = Vec::with_capacity(cap);
        let mut row_of = vec![0usize; self.src.len()];
        for i in 0..self.src.len() {
            row_of[i] = self.lines.len();
            self.lines.push(self.src[i].clone());
            self.refs.push(RowRef {
                src: i as i32,
                spot: -1,
            });
            if let Some(ks) = after.get(&i) {
                for &k in ks {
                    let sp = self.spots[k].clone();
                    let mut c = self.new_card(&sp, self.wrap_w);
                    let from_idx = sp.from.max(0) as usize;
                    c.from = row_of.get(from_idx).copied().unwrap_or(0) as i32;
                    c.first = self.lines.len() as i32;
                    let nrows = c.rows;
                    self.cards.push(c);
                    for _ in 0..nrows {
                        self.lines.push(DiffLine {
                            kind: b'n',
                            ..Default::default()
                        });
                        self.refs.push(RowRef {
                            src: -1,
                            spot: k as i32,
                        });
                    }
                }
            }
        }
    }

    /// Port of Go `(d *diffView) fit()`.
    pub fn fit(&mut self) {
        if let Some(m) = self.measure.clone() {
            let (w, h) = m();
            self.w = w;
            self.h = h;
        }
        if !self.spots.is_empty() && self.card_w() != self.wrap_w {
            self.expand();
            if self.grow {
                self.node.h(self.content_h());
            }
        }
        self.ensure_rows();
        self.clamp_top();
    }

    /// Port of Go `(d *diffView) total()`.
    pub fn total(&self) -> usize {
        if !self.foot.is_empty() {
            self.lines.len() + 1
        } else {
            self.lines.len()
        }
    }

    /// Port of Go `(d *diffView) contentH()`.
    pub fn content_h(&self) -> f64 {
        (self.total() as f64) * DIFF_ROW_H
    }

    /// Port of Go `(d *diffView) visibleRows()`.
    pub fn visible_rows(&self) -> usize {
        if self.h <= 0.0 {
            return 1;
        }
        (self.h / DIFF_ROW_H).ceil() as usize + 1
    }

    /// Port of Go `(d *diffView) ensureRows()`.
    pub fn ensure_rows(&mut self) {
        let want = self.visible_rows().min(self.total());
        while self.rows.len() < want {
            let old = label("").font_size(DIFF_FONT).mono();
            let new_ = label("").font_size(DIFF_FONT).mono();
            let sign = label("").font_size(DIFF_FONT).mono();
            let text = label("").font_size(DIFF_FONT).mono();
            let flag = icon("", 12.0, "$accent");
            let act = rich_text(Vec::<Span>::new()).font_size(12.0);
            let mark = panel().w(0.0).bg("$accent");
            let old_cell = panel().kids([old.anchor(A {
                right: px(6.0),
                center_y: px(-DIFF_SEAM / 2.0),
                ..A::default()
            })]);
            let new_cell = panel().kids([new_.anchor(A {
                right: px(6.0),
                center_y: px(-DIFF_SEAM / 2.0),
                ..A::default()
            })]);
            let box_ = panel().h(DIFF_ROW_H + DIFF_SEAM).clips().kids([
                old_cell.clone(),
                new_cell.clone(),
                sign.clone(),
                text.clone(),
                act.clone(),
                mark.clone(),
                flag.clone(),
            ]);
            self.rows_box.add(box_.clone());
            self.rows.push(DiffRow {
                box_,
                old_cell,
                new_cell,
                old,
                new: new_,
                sign,
                text,
                mark,
                flag,
                act,
            });
        }
        while self.rows.len() > want {
            if let Some(r) = self.rows.pop() {
                r.box_.remove();
            }
        }
        let g = self.gutter_w();
        let laid = [self.rows.len() as f64, self.num_w, g];
        if self.laid == laid {
            return;
        }
        self.laid = laid;
        for (i, r) in self.rows.iter().enumerate() {
            r.box_.anchor(A {
                left: px(0.0),
                right: px(0.0),
                top: px((i as f64) * DIFF_ROW_H),
                ..A::default()
            });
            r.old_cell
                .anchor(A {
                    left: px(g),
                    top: px(0.0),
                    bottom: px(0.0),
                    ..A::default()
                })
                .w(self.num_w);
            r.new_cell
                .anchor(A {
                    left: px(g + self.num_w),
                    top: px(0.0),
                    bottom: px(0.0),
                    ..A::default()
                })
                .w(self.num_w);
            r.sign.anchor(A {
                left: px(g + 2.0 * self.num_w + DIFF_PAD_L),
                center_y: px(-DIFF_SEAM / 2.0),
                ..A::default()
            });
            r.text.anchor(A {
                left: px(g + 2.0 * self.num_w + DIFF_PAD_L + 2.0 * DIFF_CHAR_W),
                center_y: px(-DIFF_SEAM / 2.0),
                ..A::default()
            });
            r.act.anchor(A {
                right: px(DIFF_BAR_W + 8.0),
                center_y: px(-DIFF_SEAM / 2.0),
                ..A::default()
            });
            r.flag.anchor(A {
                left: px(6.0),
                center_y: px(-DIFF_SEAM / 2.0),
                ..A::default()
            });
            r.mark.anchor(A {
                left: px(0.0),
                top: px(0.0),
                bottom: px(0.0),
                ..A::default()
            });
        }
        self.rows_box.h((self.rows.len() as f64) * DIFF_ROW_H);
    }

    /// Port of Go `(d *diffView) maxTop()`.
    pub fn max_top(&self) -> f64 {
        (self.content_h() - self.h).max(0.0)
    }

    /// Port of Go `(d *diffView) textCols()`.
    pub fn text_cols(&self) -> usize {
        let avail = self.w
            - self.gutter_w()
            - 2.0 * self.num_w
            - DIFF_PAD_L
            - 2.0 * DIFF_CHAR_W
            - DIFF_BAR_W;
        let cols = (avail / DIFF_CHAR_W) as isize;
        cols.max(8) as usize
    }

    /// Port of Go `(d *diffView) clampTop()`.
    pub fn clamp_top(&mut self) {
        self.top = self.top.max(0.0).min(self.max_top());
        let max_col = (self.widest as i32 - self.text_cols() as i32 + 4).max(0);
        self.col = self.col.max(0).min(max_col);
    }

    /// Port of Go `(d *diffView) scrollBy(dx, dy)`.
    pub fn scroll_by(&mut self, dx: f64, dy: f64) {
        let (top, col) = (self.top, self.col);
        self.top += dy;
        self.col += (dx / DIFF_CHAR_W).round() as i32;
        self.fit();
        if top != self.top || col != self.col {
            self.bind();
        }
    }

    /// Port of Go `(d *diffView) first()`.
    pub fn first(&self) -> usize {
        (self.top / DIFF_ROW_H).max(0.0) as usize
    }

    /// Port of Go `(d *diffView) bind()`.
    pub fn bind(&mut self) {
        self.fit();
        let first = self.first();
        self.rows_box.anchor(A {
            left: px(0.0),
            right: px(0.0),
            top: px(-(self.top % DIFF_ROW_H)),
            ..A::default()
        });
        let cols = self.text_cols();
        for i in 0..self.rows.len() {
            let n = first + i;
            let r = self.rows[i].clone();
            if n < self.lines.len() {
                let l = self.lines[n].clone();
                self.paint(&r, &l, cols);
                self.decorate(&r, Some(n));
            } else if n == self.lines.len() && !self.foot.is_empty() {
                let l = DiffLine {
                    kind: b'~',
                    text: self.foot.clone(),
                    ..Default::default()
                };
                self.paint(&r, &l, cols);
                self.decorate(&r, None);
            } else {
                let l = DiffLine {
                    kind: 0,
                    ..Default::default()
                };
                self.paint(&r, &l, cols);
                self.decorate(&r, None);
            }
        }
        self.place_thumb();
        self.place_cards();
        self.place_ticks();
    }

    /// Port of Go `(d *diffView) placeThumb()`.
    pub fn place_thumb(&self) {
        let ch = self.content_h();
        if ch <= self.h || self.h <= 0.0 {
            self.thumb.h(0.0);
            return;
        }
        let th = (self.h * self.h / ch).max(24.0);
        let y = (self.h - th) * self.top / self.max_top();
        self.thumb.h(th).anchor(A {
            right: px(1.0),
            top: px(y),
            ..A::default()
        });
    }

    /// Port of Go `(d *diffView) paint(r, l, cols)`.
    pub fn paint(&self, r: &DiffRow, l: &DiffLine, cols: usize) {
        let (bg, gutter, ink) = diff_style(l.kind);
        r.box_.bg(bg);
        let (mut old, mut nw, mut sign) = (line_no(l.old), line_no(l.new), String::new());
        let mut text = l.text.as_str();
        match l.kind {
            b'+' | b'-' => {
                sign.push(l.kind as char);
            }
            b'@' | b'~' => {
                old.clear();
                nw.clear();
            }
            0 | b'n' => {
                old.clear();
                nw.clear();
                text = "";
            }
            _ => {}
        }
        r.old.set_text(&old).set_color(gutter);
        r.new.set_text(&nw).set_color(gutter);
        r.sign.set_text(&sign).set_color(gutter);
        if l.kind == b'@' || l.kind == b'~' {
            r.text.set_text(slice_cols(text, 0, cols)).set_color(ink);
            return;
        }
        let expanded = expand_tabs(text);
        r.text
            .set_text(slice_cols(&expanded, self.col.max(0) as usize, cols))
            .set_color(ink);
    }

    /// Port of Go `(d *diffView) decorate(r, n)`.
    pub fn decorate(&self, r: &DiffRow, n: Option<usize>) {
        let mut flag = "";
        let mut mark = false;
        let mut acts = String::new();
        let mut marker: Vec<Span> = Vec::new();
        if let Some(n) = n {
            let rf = self.refs[n];
            if rf.spot >= 0 {
                mark = true;
            } else if rf.src >= 0 && self.marked[rf.src as usize] {
                mark = true;
                if self.starts[rf.src as usize] {
                    flag = IC_NOTE;
                }
            }
            if rf.src >= 0 && self.lines[n].kind == b'@' {
                let count = self.hunk_notes.get(&(rf.src as usize)).copied().unwrap_or(0);
                marker = note_spans(count);
            }
            if self.selected(n) {
                r.box_.bg("$control");
            }
            for (i, a) in self.row_actions(n).into_iter().enumerate() {
                if i > 0 {
                    acts.push_str(ACT_GAP);
                }
                acts.push_str(&a.label);
            }
        }
        r.flag.set_text(flag);
        if !acts.is_empty() && !marker.is_empty() {
            marker.push(Span::new(ACT_GAP));
        }
        if !acts.is_empty() {
            marker.push(Span::new(&acts).color("$accent"));
        }
        r.act.set_spans(marker.clone());
        if let Some(n) = n {
            if self.lines[n].kind == b'@' && !marker.is_empty() {
                let room = spans_w(&marker, DIFF_FONT) + 2.0 * DIFF_PAD_L;
                let shrink = (room / DIFF_CHAR_W).ceil() as usize;
                let keep = self.text_cols().saturating_sub(shrink);
                r.text.set_text(slice_cols(&self.lines[n].text, 0, keep));
            }
        }
        r.mark.w(if mark { 3.0 } else { 0.0 });
    }

    /// Port of Go `(d *diffView) rowActions(n)`.
    pub fn row_actions(&self, n: usize) -> Vec<RowAction> {
        if n >= self.refs.len() {
            return Vec::new();
        }
        let rf = self.refs[n];
        if rf.spot >= 0 || rf.src < 0 {
            return Vec::new();
        }
        let Some(actions) = &self.actions else {
            return Vec::new();
        };
        actions(rf.src as usize)
    }

    /// Port of Go `(d *diffView) rowAt(y)`.
    pub fn row_at(&self, y: f64) -> i32 {
        ((self.top + y) / DIFF_ROW_H).floor() as i32
    }

    /// Port of Go `(d *diffView) hitAction(n, x)`.
    pub fn hit_action(&self, n: i32, x: f64) -> Option<Rc<dyn Fn()>> {
        if n < 0 {
            return None;
        }
        let acts = self.row_actions(n as usize);
        if acts.is_empty() {
            return None;
        }
        let mut lbl = String::new();
        for (i, a) in acts.iter().enumerate() {
            if i > 0 {
                lbl.push_str(ACT_GAP);
            }
            lbl.push_str(&a.label);
        }
        let mut left = self.w - DIFF_BAR_W - 8.0 - text_w(&lbl, 12.0, false);
        for a in acts {
            let w = text_w(&a.label, 12.0, false);
            if x >= left - 4.0 && x <= left + w + 4.0 {
                return Some(a.run);
            }
            left += w + text_w(ACT_GAP, 12.0, false);
        }
        None
    }

    /// Computes the state change for a pointer press and returns any callback to run
    /// after releasing the borrow on `DiffView`.
    pub fn press_action(&mut self, x: f64, y: f64) -> Option<Box<dyn FnOnce()>> {
        if let Some(run) = self.hit_card(x, y) {
            return Some(Box::new(move || run()));
        }
        let n = self.row_at(y);
        if let Some(run) = self.hit_action(n, x) {
            return Some(Box::new(move || run()));
        }
        if n >= 0 && (n as usize) < self.lines.len() && is_code(&self.lines[n as usize]) {
            self.sel = [n, n];
            self.dragging = true;
        } else {
            self.sel = [-1, -1];
            self.dragging = false;
        }
        self.bind();
        if !self.dragging {
            if let Some(cb) = self.on_select.clone() {
                return Some(Box::new(move || cb(Vec::new())));
            }
        }
        None
    }

    /// Port of Go `(d *diffView) press(x, y)` — safe against re-entrant callbacks.
    pub fn press(dv: &DiffViewRef, x: f64, y: f64) {
        let cb = dv.borrow_mut().press_action(x, y);
        if let Some(cb) = cb {
            cb();
        }
    }

    /// Port of Go `(d *diffView) drag(y)`.
    pub fn drag(&mut self, y: f64) {
        if !self.dragging || self.lines.is_empty() {
            return;
        }
        let n = self.row_at(y).clamp(0, self.lines.len() as i32 - 1);
        if n != self.sel[1] {
            self.sel[1] = n;
            self.bind();
        }
    }

    /// Computes the state change for pointer release and returns the `on_select` callback if any.
    pub fn drop_action(&mut self, y: f64) -> Option<Box<dyn FnOnce()>> {
        if !self.dragging {
            return None;
        }
        self.drag(y);
        self.dragging = false;
        let sel = self.selection();
        self.on_select
            .clone()
            .map(|cb| Box::new(move || cb(sel)) as Box<dyn FnOnce()>)
    }

    /// Port of Go `(d *diffView) drop(y)` — safe against re-entrant callbacks.
    pub fn drop_at(dv: &DiffViewRef, y: f64) {
        let cb = dv.borrow_mut().drop_action(y);
        if let Some(cb) = cb {
            cb();
        }
    }

    /// Port of Go `(d *diffView) selected(n)`.
    pub fn selected(&self, n: usize) -> bool {
        let lo = self.sel[0].min(self.sel[1]);
        let hi = self.sel[0].max(self.sel[1]);
        let ni = n as i32;
        lo >= 0 && ni >= lo && ni <= hi && n < self.lines.len() && is_code(&self.lines[n])
    }

    /// Port of Go `(d *diffView) selection()`.
    pub fn selection(&self) -> Vec<DiffLine> {
        let mut out = Vec::new();
        for n in 0..self.lines.len() {
            if self.selected(n) {
                out.push(self.lines[n].clone());
            }
        }
        out
    }

    /// Port of Go `(d *diffView) clearSelection()`.
    pub fn clear_selection(&mut self) {
        self.sel = [-1, -1];
        self.dragging = false;
        self.bind();
    }
}

fn attach_pointer(me: Weak<RefCell<DiffView>>, g: Node) -> Node {
    let w_pick = me.clone();
    let w_drag = me.clone();
    let w_drop = me;
    g.on_pick(move |x, y, _| {
        if let Some(dv) = w_pick.upgrade() {
            DiffView::press(&dv, x, y);
        }
    })
    .on_drag_to(move |_, y| {
        if let Some(dv) = w_drag.upgrade() {
            dv.borrow_mut().drag(y);
        }
    })
    .on_drop(move |_, y| {
        if let Some(dv) = w_drop.upgrade() {
            DiffView::drop_at(&dv, y);
        }
    })
}

/// Port of Go `lineNo(n)`.
pub fn line_no(n: i64) -> String {
    if n <= 0 {
        String::new()
    } else {
        n.to_string()
    }
}

/// Port of Go `diffStyle(kind)`.
pub fn diff_style(kind: u8) -> (&'static str, &'static str, &'static str) {
    match kind {
        b'+' => ("$diffAddBg", "$diffAdd", "$ink"),
        b'-' => ("$diffDelBg", "$diffDel", "$ink"),
        b'@' => ("$panelAlt", "$inkFaint", "$inkFaint"),
        b'\\' | b'~' => ("$codeBg", "$inkFaint", "$inkFaint"),
        _ => ("$codeBg", "$inkFaint", "$ink"),
    }
}

/// Port of Go `sliceCols(s, from, n)`.
pub fn slice_cols(s: &str, from: usize, n: usize) -> String {
    let rs: Vec<char> = s.chars().collect();
    if from >= rs.len() {
        return String::new();
    }
    let slice = &rs[from..];
    if slice.len() > n {
        let mut out: String = slice[..n.saturating_sub(1)].iter().collect();
        out.push('…');
        out
    } else {
        slice.iter().collect()
    }
}

/// Port of Go `diffStat(added, deleted)`.
pub fn diff_stat(added: i64, deleted: i64) -> String {
    format!("+{added} −{deleted}")
}

/// Port of Go `isCode(l)`.
pub fn is_code(l: &DiffLine) -> bool {
    matches!(l.kind, b'+' | b'-' | b' ')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn dl(kind: char, old: i64, new: i64, text: &str) -> DiffLine {
        DiffLine {
            kind: kind as u8,
            old,
            new,
            text: text.to_string(),
        }
    }

    #[test]
    fn diff_style_and_helpers_match_go() {
        assert_eq!(diff_style(b'+'), ("$diffAddBg", "$diffAdd", "$ink"));
        assert_eq!(diff_style(b'-'), ("$diffDelBg", "$diffDel", "$ink"));
        assert_eq!(diff_style(b'@'), ("$panelAlt", "$inkFaint", "$inkFaint"));
        assert_eq!(diff_style(b'~'), ("$codeBg", "$inkFaint", "$inkFaint"));
        assert_eq!(diff_style(b' '), ("$codeBg", "$inkFaint", "$ink"));
        assert_eq!(line_no(0), "");
        assert_eq!(line_no(42), "42");
        assert_eq!(diff_stat(3, 1), "+3 −1");
        assert_eq!(slice_cols("abcdef", 2, 3), "cd…");
        assert_eq!(slice_cols("abcdef", 2, 10), "cdef");
        assert_eq!(slice_cols("abc", 5, 3), "");
    }

    #[test]
    fn diff_view_renders_scrolls_selects_and_runs_hunk_actions() {
        let dv = DiffView::new();
        let clicked = Rc::new(Cell::new(false));
        let selected_count = Rc::new(Cell::new(0usize));
        {
            let mut d = dv.borrow_mut();
            d.measure = Some(Rc::new(|| (600.0, 90.0)));
            let clicked_c = clicked.clone();
            d.actions = Some(Rc::new(move |src| {
                if src == 0 {
                    let clicked_c = clicked_c.clone();
                    vec![RowAction {
                        label: "Discuss".into(),
                        run: Rc::new(move || clicked_c.set(true)),
                    }]
                } else {
                    vec![]
                }
            }));
            let sel_c = selected_count.clone();
            d.on_select = Some(Rc::new(move |lines| sel_c.set(lines.len())));
            d.set_lines(
                vec![
                    dl('@', 0, 0, "@@ -1,3 +1,3 @@"),
                    dl(' ', 1, 1, "func main() {"),
                    dl('-', 2, 0, "\told()"),
                    dl('+', 0, 2, "\tnew()"),
                    dl(' ', 3, 3, "}"),
                ],
                "",
            );
        }

        // Hunk row action hit test near right edge
        DiffView::press(&dv, 570.0, 8.0);
        assert!(clicked.get(), "clicking Discuss action should fire callback");

        // Drag selection across rows 2 and 3 (old and new lines)
        DiffView::press(&dv, 120.0, 2.0 * DIFF_ROW_H + 5.0);
        dv.borrow_mut().drag(3.0 * DIFF_ROW_H + 5.0);
        DiffView::drop_at(&dv, 3.0 * DIFF_ROW_H + 5.0);
        assert_eq!(selected_count.get(), 2);
        assert_eq!(dv.borrow().selection().len(), 2);

        // Clicking hunk clears selection
        DiffView::press(&dv, 40.0, 5.0);
        assert_eq!(selected_count.get(), 0);
        assert!(dv.borrow().selection().is_empty());
    }
}
