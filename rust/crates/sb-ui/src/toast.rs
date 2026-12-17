//! Port of toast.go: transient top-right toast notifications with click-to-dismiss
//! and auto-dismiss proportional to wrapped line count.

use std::time::Duration;

use caution::{glass, label, panel, px, Node, A};

use crate::header::HEADER_PAD_R;
use crate::measure::{text_w, wrap_lines};
use crate::view::{fill, View};

pub const TOAST_FOR: Duration = Duration::from_secs(4);
pub const TOAST_MAX_W: f64 = 420.0;
pub const TOAST_PAD_X: f64 = 14.0;
pub const TOAST_LINE_H: f64 = 18.0;
pub const TOAST_GAP: f64 = 8.0;
pub const TOAST_HANG: f64 = 12.0;

struct ToastLine {
    text: String,
    hang: bool,
}

impl View {
    /// Port of Go `(v *View) toast(text string)` (toast.go).
    pub fn toast(&mut self, text: &str) {
        let mut lines = Vec::new();
        let wrap_w = TOAST_MAX_W - 2.0 * TOAST_PAD_X - TOAST_HANG;
        for para in text.split('\n') {
            for (i, l) in wrap_lines(para, 13.0, wrap_w).into_iter().enumerate() {
                lines.push(ToastLine { text: l, hang: i > 0 });
            }
        }
        let mut w = 0.0f64;
        for l in &lines {
            let line_w = (text_w(&l.text, 13.0, false) * 1.05 + 2.0 * TOAST_PAD_X + TOAST_HANG)
                .min(TOAST_MAX_W);
            w = w.max(line_w);
        }
        let Some(toast_box) = self.toast_box.clone() else {
            return;
        };
        let n = panel()
            .w(w)
            .h(lines.len() as f64 * TOAST_LINE_H + 20.0)
            .bg("$panel")
            .radius(8.0)
            .border("$edge", 1.0)
            .shadow(18.0, 0.0, 6.0, "#00000040")
            .fade_in(Duration::from_millis(150));

        let gone = {
            let n = n.clone();
            let tb = toast_box.clone();
            move || {
                if n.parent().as_ref() == Some(&tb) {
                    n.remove();
                }
            }
        };

        // one label per measured line so the box height matches what is drawn
        let mut kids: Vec<Node> = Vec::with_capacity(lines.len() + 1);
        for (i, l) in lines.iter().enumerate() {
            let x = if l.hang {
                TOAST_PAD_X + TOAST_HANG
            } else {
                TOAST_PAD_X
            };
            kids.push(
                label(&l.text)
                    .font_size(13.0)
                    .color("$ink")
                    .anchor(A {
                        left: px(x),
                        top: px(10.0 + i as f64 * TOAST_LINE_H),
                        ..A::default()
                    }),
            );
        }
        let gone_click = gone.clone();
        kids.push(
            glass()
                .anchor(fill())
                .on_pick(move |_, _, _| gone_click()),
        );
        n.kids(kids);

        let head = self
            .header
            .as_ref()
            .and_then(|h| h.prop_f64("height"))
            .unwrap_or(0.0);
        let bar = self
            .ui_bar
            .as_ref()
            .and_then(|b| b.prop_f64("height"))
            .unwrap_or(0.0);
        toast_box.anchor(A {
            right: px(HEADER_PAD_R),
            top: px(head + bar + 1.0 + TOAST_GAP),
            ..A::default()
        });
        toast_box.add(n);

        if let Some(later) = self.later() {
            let extra = (lines.len().saturating_sub(1)).min(6) as u64;
            later(
                TOAST_FOR + Duration::from_secs(extra),
                Box::new(move || gone()),
            );
        }
    }
}
