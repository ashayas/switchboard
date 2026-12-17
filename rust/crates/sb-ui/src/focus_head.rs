//! Port of focus_head.go: focus header width measurement, responsive fit (`fit_head_row`),
//! and `FocusHead` helper embedded by `focus.rs`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use caution::gfx::FontOpts;
use caution::{px, Node, A};

use crate::icons::StateMark;
use crate::measure::drawn_w;
use crate::view::{set_kid, set_kids, FlagRow, LaterFn, OpSlot};

pub const HEAD_LEFT: f64 = 58.0;
pub const HEAD_EDGE: f64 = 14.0;
pub const HEAD_CLEAR: f64 = 16.0;
pub const HEAD_ROW_GAP: f64 = 9.0;
pub const HEAD_END_GAP: f64 = 8.0;

pub fn prop_w(n: &Node) -> f64 {
    n.prop_f64("width").unwrap_or(0.0)
}

pub fn stack_gap(n: &Node) -> f64 {
    n.prop_f64("spacing").unwrap_or(8.0)
}

pub fn stack_w(n: &Node) -> f64 {
    let kids = n.children();
    let mut w = stack_gap(n) * (kids.len().saturating_sub(1) as f64);
    for k in &kids {
        w += prop_w(k);
    }
    w
}

pub fn label_w(s: &str, size: f64, weight: i32) -> f64 {
    if s.is_empty() {
        return 0.0;
    }
    drawn_w(
        s,
        size,
        FontOpts {
            weight,
            ..Default::default()
        },
    )
    .ceil()
        + 1.0
}

/// Port of Go `fitHeadRow` (focus_head.go).
/// Returns `(show_chip, show_status, title_w)`.
pub fn fit_head_row(
    avail: f64,
    lead: f64,
    title: f64,
    op: f64,
    chip: f64,
    status: f64,
    trail: f64,
) -> (bool, bool, f64) {
    let need = |c: bool, s: bool| -> f64 {
        let mut w = lead + HEAD_ROW_GAP + title + op;
        if c && chip > 0.0 {
            w += HEAD_ROW_GAP + chip;
        }
        if s && status > 0.0 {
            w += HEAD_ROW_GAP + status;
        }
        if trail > 0.0 {
            w += HEAD_ROW_GAP + trail;
        }
        w
    };
    if need(true, true) <= avail {
        (true, true, title)
    } else if need(true, false) <= avail {
        (true, false, title)
    } else {
        let shrunk = (title - (need(false, false) - avail)).max(0.0).min(title);
        (false, false, shrunk)
    }
}

/// Header nodes and cached text/widths for `FocusView` (`focus_head.go`).
/// `focus.rs` can embed this struct (or pass a `FocusHead` by ref) to invoke `fit_head` and
/// `measure_head` directly.
pub struct FocusHead {
    pub top: Option<Node>,
    pub back: Option<Node>,
    pub head: Option<Node>,
    pub row: Option<Node>,
    pub ends: Option<Node>,
    pub icon: Option<StateMark>,
    pub title_row: Option<Node>,
    pub title: Option<Node>,
    pub title_text: String,
    pub state_box: Option<Node>,
    pub state_text: String,
    pub agent_chip: Option<Node>,
    pub op: OpSlot,
    pub flags: FlagRow,
    pub top_w: f64,
}

impl FocusHead {
    /// Port of Go `(f *focusView) fitHead()` (focus_head.go).
    pub fn fit_head(&mut self) {
        let (Some(row), Some(ends), Some(head), Some(top), Some(back)) = (
            self.row.clone(),
            self.ends.clone(),
            self.head.clone(),
            self.top.clone(),
            self.back.clone(),
        ) else {
            return;
        };
        let clear = HEAD_EDGE + stack_w(&ends) + HEAD_CLEAR;
        head.anchor(A {
            left: px(HEAD_LEFT),
            right: px(clear),
            center_y: px(0.0),
            ..A::default()
        });
        let avail = if self.top_w > 0.0 {
            self.top_w - HEAD_LEFT - clear
        } else {
            f64::INFINITY
        };
        let back_w = back.children().first().map(prop_w).unwrap_or(0.0);
        set_kid(
            &top,
            &back,
            self.top_w <= 0.0 || self.top_w - clear >= HEAD_EDGE + back_w + HEAD_END_GAP,
        );
        let title = label_w(&self.title_text, 15.0, 650);
        let status = if !self.state_text.is_empty() {
            label_w(&self.state_text, 12.0, 550) + 4.0
        } else {
            0.0
        };
        let lead = self.icon.as_ref().map(|i| prop_w(&i.box_)).unwrap_or(0.0);
        let title_row = match &self.title_row {
            Some(tr) => tr.clone(),
            None => return,
        };
        let op_w = stack_gap(&title_row) + stack_w(&self.op.box_);
        let chip_w = self.agent_chip.as_ref().map(prop_w).unwrap_or(0.0);
        let (chip, stat, tw) = fit_head_row(avail, lead, title, op_w, chip_w, status, self.flags.w);
        if let Some(t) = &self.title {
            t.w(tw);
        }
        if let Some(sb) = &self.state_box {
            sb.w(status);
        }
        let mut kids = Vec::new();
        if let Some(ic) = &self.icon {
            kids.push(ic.box_.clone());
        }
        kids.push(title_row);
        if chip {
            if let Some(ac) = &self.agent_chip {
                kids.push(ac.clone());
            }
        }
        if stat && status > 0.0 {
            if let Some(sb) = &self.state_box {
                kids.push(sb.clone());
            }
        }
        if self.flags.w > 0.0 {
            kids.push(self.flags.box_.clone());
        }
        set_kids(&row, &kids);
    }

    /// Port of Go `(f *focusView) measureHead()` (focus_head.go).
    /// `is_active` should return true while this `FocusHead` is still the active focus view.
    pub fn measure_head(
        head: Rc<RefCell<FocusHead>>,
        later: Option<LaterFn>,
        is_active: Rc<dyn Fn() -> bool>,
    ) {
        let Some(top) = head.borrow().top.clone() else {
            return;
        };
        let head2 = head.clone();
        let later2 = later.clone();
        let active2 = is_active.clone();
        top.bounds(move |_, _, w, _| {
            if !active2() {
                return;
            }
            {
                let mut h = head2.borrow_mut();
                if w == h.top_w && w > 0.0 {
                    return;
                }
                h.top_w = w;
                h.fit_head();
            }
            if let Some(later) = later2.clone() {
                let head3 = head2.clone();
                let later3 = later2.clone();
                let active3 = active2.clone();
                later(
                    Duration::from_millis(100),
                    Box::new(move || FocusHead::measure_head(head3, later3, active3)),
                );
            }
        });
    }
}
