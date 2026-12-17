//! Port of note_card.go: inline reasoning note cards inside `DiffView`, span word wrapping,
//! scrollbar tick rail, hit testing (Dismiss & markdown links), and reveal scrolling.

use std::rc::Rc;

use caution::{glass, label, measure_text, panel, px, rich_text, Node, Span, TextOpts, A};
use sb_core::DiffLine;

use crate::diffview::{DiffView, NoteSpot, DIFF_BAR_W, DIFF_CHAR_W, DIFF_FONT, DIFF_PAD_L, DIFF_ROW_H};
use crate::markdown::markdown_spans;
use crate::notes_view::IC_NOTE;
use crate::view::fill;

pub const NOTE_CARD_W: f64 = 620.0;
pub const NOTE_CARD_MIN_W: f64 = 180.0;
pub const NOTE_CARD_PAD: f64 = 12.0;
pub const NOTE_CARD_GAP: f64 = 5.0;
pub const NOTE_HEAD_H: f64 = 18.0;
pub const NOTE_LINE_H: f64 = 18.0;
pub const NOTE_GUTTER_W: f64 = 22.0;
pub const NOTE_TICK_H: f64 = 12.0;
pub const NOTE_SOURCE: &str = "Agent's reasoning";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NoteLine {
    pub spans: Vec<Span>,
    pub indent: f64,
}

#[derive(Clone)]
pub struct NoteHit {
    pub x0: f64,
    pub x1: f64,
    pub y0: f64,
    pub y1: f64,
    pub run: Rc<dyn Fn()>,
}

#[derive(Clone)]
pub struct NoteCard {
    pub id: String,
    pub from: i32,
    pub first: i32,
    pub rows: i32,
    pub node: Node,
    pub hits: Vec<NoteHit>,
}

/// Port of Go `withText(sp, text)` (links.go).
pub fn with_text(mut sp: Span, text: impl Into<String>) -> Span {
    sp.text = text.into();
    sp
}

/// Port of Go `spanW(s, size)`.
pub fn span_w(s: &Span, size: f64) -> f64 {
    let w = if s.bold { 700 } else { 0 };
    let (n, _) = measure_text(
        &s.text,
        size,
        &TextOpts {
            mono: s.mono,
            italic: s.italic,
            weight: w,
            family: s.font.clone(),
        },
    );
    n
}

/// Port of Go `spansW(spans, size)`.
pub fn spans_w(spans: &[Span], size: f64) -> f64 {
    spans.iter().map(|s| span_w(s, size)).sum()
}

/// Port of Go `splitWords(spans)`.
pub fn split_words(spans: &[Span]) -> Vec<Span> {
    let mut out = Vec::new();
    for s in spans {
        for (i, mut para) in s.text.split('\n').enumerate() {
            if i > 0 {
                out.push(Span::new("\n"));
            }
            while !para.is_empty() {
                let trimmed = para.trim_start_matches([' ', '\t']);
                let mut end = para.len() - trimmed.len();
                if end == 0 {
                    end = para.find([' ', '\t']).unwrap_or(para.len());
                }
                out.push(with_text(s.clone(), &para[..end]));
                para = &para[end..];
            }
        }
    }
    out
}

/// Port of Go `joinSpans(words)`.
pub fn join_spans(words: Vec<Span>) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for w in words {
        if let Some(last) = out.last_mut() {
            if with_text(last.clone(), "") == with_text(w.clone(), "") {
                last.text.push_str(&w.text);
                continue;
            }
        }
        out.push(w);
    }
    out
}

/// Port of Go `wrapSpans(spans, size, width)`.
pub fn wrap_spans(spans: &[Span], size: f64, width: f64) -> Vec<NoteLine> {
    let mut lines: Vec<NoteLine> = Vec::new();
    let mut line: Vec<Span> = Vec::new();
    let (mut used, mut indent, mut hang) = (0.0, 0.0, 0.0);
    let flush = |lines: &mut Vec<NoteLine>, line: &mut Vec<Span>, used: &mut f64, indent: f64| {
        let taken = std::mem::take(line);
        lines.push(NoteLine {
            spans: join_spans(taken),
            indent,
        });
        *used = 0.0;
    };
    for mut w in split_words(spans) {
        if w.text == "\n" {
            flush(&mut lines, &mut line, &mut used, indent);
            indent = 0.0;
            hang = 0.0;
            continue;
        }
        if line.is_empty() && w.text.trim() == "•" {
            hang = span_w(&with_text(w.clone(), "• "), size);
        }
        let mut need = span_w(&w, size);
        if !line.is_empty() && indent + used + need > width {
            flush(&mut lines, &mut line, &mut used, indent);
            indent = hang;
            if w.text.trim().is_empty() {
                continue;
            }
        }
        while indent + need > width && width > indent && need > 0.0 {
            let rs: Vec<char> = w.text.chars().collect();
            let est = (((rs.len() as f64) * (width - indent) / need) as isize) - 1;
            let cut = est.max(1) as usize;
            if cut >= rs.len() {
                break;
            }
            let head: String = rs[..cut].iter().collect();
            let tail: String = rs[cut..].iter().collect();
            line.push(with_text(w.clone(), head));
            flush(&mut lines, &mut line, &mut used, indent);
            indent = hang;
            w = with_text(w, tail);
            need = span_w(&w, size);
        }
        line.push(w);
        used += need;
    }
    flush(&mut lines, &mut line, &mut used, indent);
    lines
}

/// Port of Go `markdownSpans(md)` forwarded from `crate::markdown`.
pub fn note_markdown_spans(md: &str) -> Vec<Span> {
    markdown_spans(md)
}

impl NoteSpot {
    /// Port of Go `(sp noteSpot) label(src []diffLine) string`.
    pub fn label(&self, src: &[DiffLine]) -> String {
        if self.from < 0 || self.after < 0 || (self.after as usize) >= src.len() {
            return String::new();
        }
        let from = self.from as usize;
        let after = self.after as usize;
        let (word, a, b) = if self.side == "old" {
            ("Removed line", src[from].old, src[after].old)
        } else {
            ("Line", src[from].new, src[after].new)
        };
        if a <= 0 || b <= 0 {
            String::new()
        } else if a == b {
            format!("{word} {a}")
        } else {
            format!("{word}s {a}-{b}")
        }
    }
}

impl DiffView {
    /// Port of Go `(d *diffView) cardLeft()`.
    pub fn card_left(&self) -> f64 {
        self.gutter_w() + 2.0 * self.num_w + DIFF_PAD_L + 2.0 * DIFF_CHAR_W
    }

    /// Port of Go `(d *diffView) cardW()`.
    pub fn card_w(&self) -> f64 {
        let mut w = self.w;
        if w <= 0.0 {
            if let Some(m) = &self.measure {
                let (mw, _) = m();
                w = mw;
            }
        }
        (w - self.card_left() - DIFF_BAR_W - NOTE_CARD_PAD)
            .max(NOTE_CARD_MIN_W)
            .min(NOTE_CARD_W)
    }

    /// Port of Go `(d *diffView) gutterW()`.
    pub fn gutter_w(&self) -> f64 {
        if self.spots.is_empty() {
            0.0
        } else {
            NOTE_GUTTER_W
        }
    }

    /// Port of Go `(d *diffView) newCard(sp, width)`.
    pub fn new_card(&self, sp: &NoteSpot, width: f64) -> NoteCard {
        let spans = note_markdown_spans(sp.text.trim());
        let lines = wrap_spans(&spans, DIFF_FONT, width - 2.0 * NOTE_CARD_PAD - 4.0);
        let mut head = vec![
            Span::new(IC_NOTE).font("Lucide").color("$accent"),
            Span::new(format!("  {NOTE_SOURCE}")).bold().color("$inkDim"),
        ];
        let at = sp.label(&self.src);
        if !at.is_empty() {
            head.push(Span::new(format!("   {at}")).color("$inkFaint"));
        }
        let mut text_top = NOTE_CARD_PAD / 2.0 + NOTE_HEAD_H + 2.0;
        let tall = text_top + (lines.len() as f64) * NOTE_LINE_H + NOTE_CARD_PAD / 2.0 + 2.0;
        let rows = ((tall + 2.0 * NOTE_CARD_GAP) / DIFF_ROW_H).ceil() as i32;
        let h = (rows as f64) * DIFF_ROW_H - 2.0 * NOTE_CARD_GAP;
        let head_top = NOTE_CARD_PAD / 2.0 + (h - tall) / 4.0 + 1.0;
        text_top += (h - tall) / 2.0 + 2.0;
        let node = panel()
            .w(width)
            .h(h)
            .radius(6.0)
            .bg("$panel")
            .border("$controlEdge", 1.0)
            .clips()
            .kids([rich_text(head.clone()).font_size(DIFF_FONT).anchor(A {
                left: px(NOTE_CARD_PAD),
                top: px(head_top),
                ..A::default()
            })]);
        let mut hits = Vec::new();
        if let Some(on_dismiss) = self.on_dismiss.clone() {
            let x = NOTE_CARD_PAD + spans_w(&head, DIFF_FONT) + 18.0;
            node.add(label("Dismiss").font_size(DIFF_FONT).color("$accent").anchor(A {
                left: px(x),
                top: px(head_top),
                ..A::default()
            }));
            let id = sp.id.clone();
            hits.push(NoteHit {
                x0: x - 6.0,
                x1: x + span_w(&Span::new("Dismiss"), DIFF_FONT) + 6.0,
                y0: 0.0,
                y1: text_top,
                run: Rc::new(move || on_dismiss(&id)),
            });
        }
        for (i, l) in lines.iter().enumerate() {
            let y = text_top + (i as f64) * NOTE_LINE_H;
            node.add(
                rich_text(l.spans.clone())
                    .font_size(DIFF_FONT)
                    .color("$ink")
                    .anchor(A {
                        left: px(NOTE_CARD_PAD + l.indent),
                        top: px(y),
                        ..A::default()
                    }),
            );
            let mut x = NOTE_CARD_PAD + l.indent;
            for s in &l.spans {
                let w = span_w(s, DIFF_FONT);
                if !s.action.is_empty() {
                    if let Some(on_link) = self.on_link.clone() {
                        let target = s.action.clone();
                        hits.push(NoteHit {
                            x0: x,
                            x1: x + w,
                            y0: y,
                            y1: y + NOTE_LINE_H,
                            run: Rc::new(move || on_link(&target)),
                        });
                    }
                }
                x += w;
            }
        }
        NoteCard {
            id: sp.id.clone(),
            from: 0,
            first: 0,
            rows,
            node,
            hits,
        }
    }

    /// Port of Go `(d *diffView) placeCards()`.
    pub fn place_cards(&self) {
        let Some(card_box) = &self.card_box else {
            return;
        };
        let mut show = Vec::new();
        for c in &self.cards {
            let y = (c.first as f64) * DIFF_ROW_H - self.top;
            if y > self.h || y + (c.rows as f64) * DIFF_ROW_H < 0.0 {
                continue;
            }
            let edge = if c.id == self.focus {
                "$accent"
            } else {
                "$controlEdge"
            };
            show.push(c.node.border(edge, 1.0).anchor(A {
                left: px(self.card_left()),
                top: px(y + NOTE_CARD_GAP),
                ..A::default()
            }));
        }
        card_box.set_kids(show);
    }

    /// Port of Go `(d *diffView) placeTicks()`.
    pub fn place_ticks(&mut self) {
        let Some(rail) = self.rail.clone() else {
            return;
        };
        if self.cards.is_empty()
            || self.on_tick.is_none()
            || self.h <= 0.0
            || self.content_h() <= self.h
        {
            rail.clear();
            self.rail_at = [0.0; 3];
            return;
        }
        let at = [self.h, self.content_h(), self.cards.len() as f64];
        if self.rail_at == at {
            return;
        }
        self.rail_at = at;
        rail.clear();
        let denom = self.total().saturating_sub(1).max(1) as f64;
        for c in &self.cards {
            let y = (self.h - NOTE_TICK_H) * (c.from as f64) / denom;
            let me = self.me.clone();
            let id = c.id.clone();
            rail.add(
                panel()
                    .h(NOTE_TICK_H)
                    .anchor(A {
                        left: px(0.0),
                        right: px(0.0),
                        top: px(y),
                        ..A::default()
                    })
                    .kids([
                        panel().h(4.0).radius(1.0).bg("$accent").anchor(A {
                            left: px(2.0),
                            right: px(1.0),
                            center_y: px(0.0),
                            ..A::default()
                        }),
                        glass()
                            .anchor(fill())
                            .tip("Go to this note")
                            .on_pick(move |_, _, _| {
                                let cb = me.upgrade().and_then(|dv| dv.borrow().on_tick.clone());
                                if let Some(cb) = cb {
                                    cb(&id);
                                }
                            }),
                    ]),
            );
        }
    }

    /// Port of Go `(d *diffView) hitCard(x, y)`.
    pub fn hit_card(&self, x: f64, y: f64) -> Option<Rc<dyn Fn()>> {
        let x = x - self.card_left();
        let y = y + self.top;
        for c in &self.cards {
            let cy = y - (c.first as f64) * DIFF_ROW_H - NOTE_CARD_GAP;
            for h in &c.hits {
                if x >= h.x0 && x <= h.x1 && cy >= h.y0 && cy < h.y1 {
                    return Some(h.run.clone());
                }
            }
        }
        None
    }

    /// Port of Go `(d *diffView) reveal(id)`.
    pub fn reveal(&mut self, id: &str) {
        self.focus = id.to_string();
        self.fit();
        for c in &self.cards {
            if c.id != id {
                continue;
            }
            let top = (c.from as f64) * DIFF_ROW_H;
            let bottom = ((c.first + c.rows) as f64) * DIFF_ROW_H;
            if top < self.top || bottom > self.top + self.h {
                self.top = (top - self.h / 3.0).max(bottom + DIFF_ROW_H - self.h);
            }
        }
        self.bind();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn dl(kind: char, old: i64, new: i64, text: &str) -> DiffLine {
        DiffLine {
            kind: kind as u8,
            old,
            new,
            text: text.to_string(),
        }
    }

    #[test]
    fn wrap_spans_handles_newlines_bullets_and_long_words() {
        let spans = note_markdown_spans("- **Important** see [spec](https://example.com) now\nsecond line");
        let lines = wrap_spans(&spans, DIFF_FONT, 140.0);
        assert!(lines.len() >= 2, "expected wrapped lines, got {lines:?}");
        // Continuation of bullet line should have hanging indent > 0
        if lines.len() >= 3 {
            assert!(lines[1].indent > 0.0, "expected hanging indent on bullet wrap");
        }
        // Newline resets indent
        assert_eq!(lines.last().unwrap().indent, 0.0);
    }

    #[test]
    fn note_spot_label_formats_single_range_and_removed_lines() {
        let src = vec![
            dl(' ', 9, 9, "func Jump() {"),
            dl('-', 10, 0, "old"),
            dl('+', 0, 10, "new1"),
            dl('+', 0, 11, "new2"),
        ];
        assert_eq!(
            NoteSpot {
                side: "new".into(),
                from: 2,
                after: 2,
                ..Default::default()
            }
            .label(&src),
            "Line 10"
        );
        assert_eq!(
            NoteSpot {
                side: "new".into(),
                from: 2,
                after: 3,
                ..Default::default()
            }
            .label(&src),
            "Lines 10-11"
        );
        assert_eq!(
            NoteSpot {
                side: "old".into(),
                from: 1,
                after: 1,
                ..Default::default()
            }
            .label(&src),
            "Removed line 10"
        );
    }

    #[test]
    fn note_card_dismiss_and_link_hits_and_reveal_work() {
        let dv = DiffView::new();
        let dismissed = Rc::new(RefCell::new(String::new()));
        let linked = Rc::new(RefCell::new(String::new()));
        {
            let mut d = dv.borrow_mut();
            d.measure = Some(Rc::new(|| (900.0, 400.0)));
            let dis = dismissed.clone();
            d.on_dismiss = Some(Rc::new(move |id| *dis.borrow_mut() = id.to_string()));
            let lnk = linked.clone();
            d.on_link = Some(Rc::new(move |t| *lnk.borrow_mut() = t.to_string()));
            d.set_lines(
                vec![
                    dl('@', 0, 0, "@@ -9,3 +9,3 @@"),
                    dl(' ', 9, 9, "func Jump() {"),
                    dl('-', 10, 0, "\treturn time.Second"),
                    dl('+', 0, 10, "\treturn time.Minute"),
                ],
                "",
            );
            d.set_notes(vec![NoteSpot {
                id: "n1".into(),
                text: "See [Vogon spec](https://vogon.example/spec) for minutes.".into(),
                side: "new".into(),
                from: 3,
                after: 3,
            }]);
        }

        let (card_left, first_row, dis_hit, link_hit) = {
            let d = dv.borrow();
            assert_eq!(d.cards.len(), 1);
            assert!(d.cards[0].hits.len() >= 2, "expected Dismiss + link hit");
            (
                d.card_left(),
                d.cards[0].first,
                (d.cards[0].hits[0].x0, d.cards[0].hits[0].y0),
                (d.cards[0].hits[1].x0, d.cards[0].hits[1].y0),
            )
        };

        // Click Dismiss
        DiffView::press(
            &dv,
            card_left + dis_hit.0 + 8.0,
            (first_row as f64) * DIFF_ROW_H + NOTE_CARD_GAP + dis_hit.1 + 8.0,
        );
        assert_eq!(&*dismissed.borrow(), "n1");

        // Click markdown link
        DiffView::press(
            &dv,
            card_left + link_hit.0 + 4.0,
            (first_row as f64) * DIFF_ROW_H + NOTE_CARD_GAP + link_hit.1 + 4.0,
        );
        assert_eq!(&*linked.borrow(), "https://vogon.example/spec");

        // Reveal focuses card border with $accent
        dv.borrow_mut().reveal("n1");
        assert_eq!(dv.borrow().focus, "n1");
        assert_eq!(
            dv.borrow().cards[0].node.prop_str("borderColor").as_deref(),
            Some("$accent")
        );
    }
}
