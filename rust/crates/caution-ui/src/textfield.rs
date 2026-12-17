//! Port of terminal/ui/textfield.go: single-line text input.
//!
//! Positions (`sel_start`, `sel_end`, `anchor`) are rune (char) indices, as in Go.
//! Paint allocates nothing in steady state: the displayed string is cached as an
//! `Arc<str>` and rebuilt only when the value changes; boundary x positions reuse
//! a scratch buffer.

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use caution_gfx::{self as gfx, DisplayList, Font, FontOpts, RectOpts};
use crate::run::Run;

use crate::metrics::metrics;
use crate::semantics::{Role, Semantic};
use crate::theme::{color, T};
use crate::ui::Ui;
use crate::widget::{paint_focus_ring, Key, Size, TextInput, Widget, WidgetId};
use crate::widgets::{abs32, radius_or};

/// Undo history depth.
pub const TF_UNDO_CAP: usize = 200;
/// Largest paste (bytes) inserted directly; larger ones go to `on_large_paste`.
pub static MAX_PASTE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(64 << 10);
/// Caret blink half-period.
pub const TF_BLINK: Duration = Duration::from_millis(530);
/// The caret stops blinking (holds solid) after this long without activity.
pub const TF_BLINK_FOR: Duration = Duration::from_secs(10);
/// Typing within this window coalesces into one undo step.
const TF_COALESCE: Duration = Duration::from_secs(1);

#[inline]
pub fn max_paste() -> usize {
    MAX_PASTE.load(std::sync::atomic::Ordering::Relaxed)
}

#[inline]
pub(crate) fn tf_pad_x() -> f32 {
    metrics().space_pad
}

#[derive(Clone, Debug)]
pub(crate) struct TfSnapshot {
    value: String,
    sel_start: usize,
    sel_end: usize,
}

/// `fn(cx, id, value)`; cloned out before the call, so re-entrancy is safe.
pub type StrCb = Option<Rc<dyn Fn(&mut Ui, &str)>>;

pub struct TextField {
    pub value: String,
    pub placeholder: Arc<str>,
    pub radius: Option<f32>,
    pub font_size: f32,
    pub mono: bool,
    pub family: Arc<str>,
    pub sensitive: bool,
    pub focused: bool,
    pub nav_keys: bool,
    /// Milliseconds; consumed by the proto layer's input debounce.
    pub debounce: Option<f32>,

    pub on_input: StrCb,
    pub on_commit: StrCb,
    pub on_submit: StrCb,
    /// (shift, value, caret)
    pub on_tab: Option<Rc<dyn Fn(&mut Ui, bool, &str, usize)>>,
    pub on_nav: Option<Rc<dyn Fn(&mut Ui, i32)>>,
    pub on_dismiss: Option<Rc<dyn Fn(&mut Ui)>>,
    pub on_large_paste: StrCb,

    pub(crate) sel_start: usize,
    pub(crate) sel_end: usize,
    pub(crate) anchor: usize,
    scroll_x: f32,
    last_committed: String,
    pub(crate) last_activity: Instant,

    undo: Vec<TfSnapshot>,
    redo: Vec<TfSnapshot>,
    last_typing: Option<Instant>,

    // caches (no per-frame allocation)
    font_cache: Option<Font>,
    shown: String,
    shown_sensitive: bool,
    shown_arc: Arc<str>,
    pub(crate) xs: Vec<f32>,
}

impl Default for TextField {
    fn default() -> Self {
        Self::new()
    }
}

impl TextField {
    pub fn new() -> Self {
        TextField {
            value: String::new(),
            placeholder: Arc::from(""),
            radius: None,
            font_size: 14.0,
            mono: false,
            family: Arc::from(""),
            sensitive: false,
            focused: false,
            nav_keys: false,
            debounce: None,
            on_input: None,
            on_commit: None,
            on_submit: None,
            on_tab: None,
            on_nav: None,
            on_dismiss: None,
            on_large_paste: None,
            sel_start: 0,
            sel_end: 0,
            anchor: 0,
            scroll_x: 0.0,
            last_committed: String::new(),
            last_activity: Instant::now(),
            undo: Vec::new(),
            redo: Vec::new(),
            last_typing: None,
            font_cache: None,
            shown: String::new(),
            shown_sensitive: false,
            shown_arc: Arc::from(""),
            xs: Vec::new(),
        }
    }

    /// The field's font; rebuilt only when size/mono/family change.
    pub fn font(&mut self) -> Font {
        if let Some(f) = &self.font_cache {
            if f.size == self.font_size && f.mono == self.mono && f.family == self.family {
                return f.clone();
            }
        }
        let f = gfx::new_font(self.font_size, FontOpts { mono: self.mono, family: self.family.clone(), ..Default::default() });
        self.font_cache = Some(f.clone());
        f
    }

    /// The font for `&self` queries: the cached one when current, else built.
    pub(crate) fn font_ro(&self) -> Font {
        match &self.font_cache {
            Some(f) if f.size == self.font_size && f.mono == self.mono && f.family == self.family => f.clone(),
            _ => gfx::new_font(self.font_size, FontOpts { mono: self.mono, family: self.family.clone(), ..Default::default() }),
        }
    }

    pub fn sel_start(&self) -> usize {
        self.sel_start
    }
    pub fn sel_end(&self) -> usize {
        self.sel_end
    }

    #[doc(hidden)]
    pub fn last_activity_for_test(&mut self, at: Instant) {
        self.last_activity = at;
    }

    pub(crate) fn touch(&mut self, cx: &Ui) {
        self.last_activity = cx.now();
    }

    pub(crate) fn sel_range(&self) -> (usize, usize) {
        if self.sel_start <= self.sel_end {
            (self.sel_start, self.sel_end)
        } else {
            (self.sel_end, self.sel_start)
        }
    }

    fn rune_len(&self) -> usize {
        self.value.chars().count()
    }

    pub fn commit(&mut self, cx: &mut Ui) {
        if self.value == self.last_committed {
            return;
        }
        self.last_committed.clone_from(&self.value);
        if let Some(f) = self.on_commit.clone() {
            f(cx, &self.value);
        }
    }

    pub fn submit(&mut self, cx: &mut Ui) {
        self.commit(cx);
        if let Some(f) = self.on_submit.clone() {
            f(cx, &self.value);
        }
    }

    pub fn force_clear(&mut self, cx: &mut Ui, id: WidgetId) {
        self.value.clear();
        self.last_committed.clear();
        self.sel_start = 0;
        self.sel_end = 0;
        self.anchor = 0;
        self.scroll_x = 0.0;
        self.undo.clear();
        self.redo.clear();
        self.last_typing = None;
        self.touch(cx);
        cx.invalidate_widget(id);
    }

    pub fn force_value(&mut self, cx: &mut Ui, id: WidgetId, v: &str) {
        self.value.clear();
        self.value.push_str(v);
        self.last_committed.clear();
        self.last_committed.push_str(v);
        let n = self.rune_len();
        self.sel_start = n;
        self.sel_end = n;
        self.anchor = n;
        self.undo.clear();
        self.redo.clear();
        self.last_typing = None;
        self.touch(cx);
        cx.invalidate_widget(id);
    }

    pub fn select_all(&mut self, cx: &mut Ui, id: WidgetId) {
        self.sel_start = 0;
        self.anchor = 0;
        self.sel_end = self.rune_len();
        self.touch(cx);
        cx.invalidate_widget(id);
    }

    pub(crate) fn focus_change(&mut self, cx: &mut Ui, id: WidgetId, focused: bool) {
        self.focused = focused;
        if focused {
            self.last_committed.clone_from(&self.value);
            self.touch(cx);
        } else {
            self.commit(cx);
        }
        cx.invalidate_widget(id);
    }

    pub(crate) fn edit(&mut self, cx: &mut Ui, id: WidgetId, s: usize, e: usize, insert: &str) {
        self.edit_kind(cx, id, s, e, insert, false);
    }

    pub(crate) fn edit_kind(&mut self, cx: &mut Ui, id: WidgetId, s: usize, e: usize, insert: &str, typing: bool) {
        let n = self.rune_len();
        let s = s.min(n);
        let e = e.clamp(s, n);
        let (bs, be) = (byte_of_rune(&self.value, s), byte_of_rune(&self.value, e));
        let changed = &self.value[bs..be] != insert;
        let caret = s + insert.chars().count();
        if changed {
            self.push_undo(cx, typing);
        }
        self.value.replace_range(bs..be, insert);
        self.sel_start = caret;
        self.sel_end = caret;
        self.anchor = caret;
        self.touch(cx);
        if changed {
            if let Some(f) = self.on_input.clone() {
                f(cx, &self.value);
            }
        }
        cx.invalidate_widget(id);
    }

    fn push_undo(&mut self, cx: &Ui, typing: bool) {
        let now = cx.now();
        let coalesce = typing
            && self.last_typing.is_some_and(|t| now.duration_since(t) < TF_COALESCE)
            && !self.undo.is_empty();
        self.last_typing = if typing { Some(now) } else { None };
        self.redo.clear();
        if coalesce {
            return;
        }
        self.undo.push(TfSnapshot { value: self.value.clone(), sel_start: self.sel_start, sel_end: self.sel_end });
        if self.undo.len() > TF_UNDO_CAP {
            let drop = self.undo.len() - TF_UNDO_CAP;
            self.undo.drain(..drop);
        }
    }

    fn restore(&mut self, cx: &mut Ui, id: WidgetId, s: TfSnapshot) {
        let changed = s.value != self.value;
        self.value = s.value;
        self.sel_start = s.sel_start;
        self.sel_end = s.sel_end;
        self.anchor = s.sel_end;
        self.last_typing = None;
        self.touch(cx);
        if changed {
            if let Some(f) = self.on_input.clone() {
                f(cx, &self.value);
            }
        }
        cx.invalidate_widget(id);
    }

    pub(crate) fn undo_edit(&mut self, cx: &mut Ui, id: WidgetId) {
        let Some(top) = self.undo.pop() else { return };
        self.redo.push(TfSnapshot { value: self.value.clone(), sel_start: self.sel_start, sel_end: self.sel_end });
        self.restore(cx, id, top);
    }

    pub(crate) fn redo_edit(&mut self, cx: &mut Ui, id: WidgetId) {
        let Some(top) = self.redo.pop() else { return };
        self.undo.push(TfSnapshot { value: self.value.clone(), sel_start: self.sel_start, sel_end: self.sel_end });
        self.restore(cx, id, top);
    }

    pub(crate) fn revert(&mut self, cx: &mut Ui, id: WidgetId) -> bool {
        if self.value == self.last_committed {
            return false;
        }
        self.push_undo(cx, false);
        self.value.clone_from(&self.last_committed);
        let n = self.rune_len();
        self.sel_start = n;
        self.sel_end = n;
        self.anchor = n;
        self.touch(cx);
        if let Some(f) = self.on_input.clone() {
            f(cx, &self.value);
        }
        cx.invalidate_widget(id);
        true
    }

    pub(crate) fn move_caret(&mut self, cx: &mut Ui, id: WidgetId, to: isize, extend: bool) {
        let to = to.clamp(0, self.rune_len() as isize) as usize;
        if extend {
            self.sel_end = to;
        } else {
            self.sel_start = to;
            self.sel_end = to;
            self.anchor = to;
        }
        self.touch(cx);
        cx.invalidate_widget(id);
    }

    pub(crate) fn word_left(&self, from: usize) -> usize {
        // walk chars backwards from rune index `from`
        let b = byte_of_rune(&self.value, from);
        let mut it = self.value[..b].chars().rev().peekable();
        let mut i = self.value[..b].chars().count();
        while it.peek().is_some_and(|&r| !is_word_rune(r)) {
            it.next();
            i -= 1;
        }
        while it.peek().is_some_and(|&r| is_word_rune(r)) {
            it.next();
            i -= 1;
        }
        i
    }

    pub(crate) fn word_right(&self, from: usize) -> usize {
        let b = byte_of_rune(&self.value, from);
        let mut i = self.value[..b].chars().count();
        let mut it = self.value[b..].chars().peekable();
        while it.peek().is_some_and(|&r| !is_word_rune(r)) {
            it.next();
            i += 1;
        }
        while it.peek().is_some_and(|&r| is_word_rune(r)) {
            it.next();
            i += 1;
        }
        i
    }

    pub(crate) fn word_range_at(&self, i: usize) -> (usize, usize) {
        let n = self.rune_len();
        if n == 0 {
            return (0, 0);
        }
        let i = i.min(n - 1);
        let bi = byte_of_rune(&self.value, i);
        let (bs, be) = word_range_at_byte(&self.value, bi);
        let s = self.value[..bs].chars().count();
        let e = s + self.value[bs..be].chars().count();
        (s, e)
    }

    pub(crate) fn char_input(&mut self, cx: &mut Ui, id: WidgetId, r: char) -> bool {
        if (r as u32) < 0x20 || r as u32 == 0x7f || cx.host_text {
            return false;
        }
        cx.widget_sound(id, "type");
        let (s, e) = self.sel_range();
        let mut buf = [0u8; 4];
        let ins: &str = r.encode_utf8(&mut buf);
        self.edit_kind(cx, id, s, e, ins, true);
        true
    }

    /// The platform text-input host (IME / native field) owns editing; mirror its state.
    pub fn sync_from_host(&mut self, cx: &mut Ui, id: WidgetId, value: &str, sel_start: usize, sel_end: usize, typed: bool) {
        if value.len() as isize - self.value.len() as isize > max_paste() as isize
            && self.refuse_paste(cx, &inserted(&self.value, value))
        {
            cx.invalidate_widget(id);
            return;
        }
        let n = value.chars().count();
        let (sel_start, sel_end) = (sel_start.min(n), sel_end.min(n));
        let changed = value != self.value;
        if changed {
            self.value.clear();
            self.value.push_str(value);
        }
        if changed || sel_start != self.sel_start || sel_end != self.sel_end {
            self.sel_start = sel_start;
            self.sel_end = sel_end;
            self.anchor = sel_start;
            self.touch(cx);
        }
        if typed {
            cx.widget_sound(id, "type");
        }
        if changed {
            if let Some(f) = self.on_input.clone() {
                f(cx, &self.value);
            }
        }
        cx.invalidate_widget(id);
    }

    fn host_key(&mut self, cx: &mut Ui, id: WidgetId, k: &Key) -> bool {
        match &*k.name {
            "Enter" => {
                self.submit(cx);
                true
            }
            "Escape" => self.revert(cx, id),
            _ => false,
        }
    }

    pub(crate) fn key(&mut self, cx: &mut Ui, id: WidgetId, k: &Key) -> bool {
        if cx.host_text {
            return self.host_key(cx, id, k);
        }
        let n = self.rune_len();
        let (s, e) = self.sel_range();
        let cmdish = k.meta || k.ctrl;
        let end = self.sel_end;
        match &*k.name {
            "Enter" => {
                self.submit(cx);
                return true;
            }
            "Backspace" => {
                if s != e {
                    self.edit(cx, id, s, e, "");
                } else if k.meta {
                    self.edit(cx, id, 0, end, "");
                } else if k.alt {
                    let w = self.word_left(end);
                    self.edit(cx, id, w, end, "");
                } else if end > 0 {
                    self.edit(cx, id, end - 1, end, "");
                }
                return true;
            }
            "Delete" => {
                if s != e {
                    self.edit(cx, id, s, e, "");
                } else if end < n {
                    self.edit(cx, id, end, end + 1, "");
                }
                return true;
            }
            "Left" => {
                let to = if k.meta {
                    0
                } else if k.alt {
                    self.word_left(end) as isize
                } else if s != e && !k.shift {
                    s as isize
                } else {
                    end as isize - 1
                };
                self.move_caret(cx, id, to, k.shift);
                return true;
            }
            "Right" => {
                let to = if k.meta {
                    n
                } else if k.alt {
                    self.word_right(end)
                } else if s != e && !k.shift {
                    e
                } else {
                    end + 1
                };
                self.move_caret(cx, id, to as isize, k.shift);
                return true;
            }
            "Up" | "Home" => {
                self.move_caret(cx, id, 0, k.shift);
                return true;
            }
            "Down" | "End" => {
                self.move_caret(cx, id, n as isize, k.shift);
                return true;
            }
            "a" if cmdish => {
                self.select_all(cx, id);
                return true;
            }
            "c" if cmdish && s != e => {
                self.write_clipboard(cx, s, e);
                return true;
            }
            "x" if cmdish => {
                if s != e {
                    self.write_clipboard(cx, s, e);
                    self.edit(cx, id, s, e, "");
                }
                return true;
            }
            "v" if cmdish => {
                self.paste(cx, id, false);
                return true;
            }
            "z" if cmdish => {
                if k.shift {
                    self.redo_edit(cx, id);
                } else {
                    self.undo_edit(cx, id);
                }
                return true;
            }
            "Escape" => return self.revert(cx, id),
            _ => {}
        }
        false
    }

    pub(crate) fn write_clipboard(&mut self, cx: &mut Ui, s: usize, e: usize) {
        let (bs, be) = (byte_of_rune(&self.value, s), byte_of_rune(&self.value, e));
        if let Some(f) = cx.write_clipboard.as_mut() {
            f(&self.value[bs..be]);
        }
    }

    /// Replace the selection with `s`.
    pub fn insert(&mut self, cx: &mut Ui, id: WidgetId, s: &str) {
        let (a, b) = self.sel_range();
        self.edit(cx, id, a, b, s);
    }

    pub(crate) fn refuse_paste(&mut self, cx: &mut Ui, text: &str) -> bool {
        if text.len() <= max_paste() {
            return false;
        }
        if let Some(f) = self.on_large_paste.clone() {
            f(cx, text);
        }
        true
    }

    /// Cmd/Ctrl+V. `multiline` keeps newlines (TextArea); otherwise newlines and
    /// tabs become spaces. Other control characters are dropped.
    pub(crate) fn paste(&mut self, cx: &mut Ui, id: WidgetId, multiline: bool) {
        let Some(read) = cx.read_clipboard.as_mut() else { return };
        let raw = read();
        if self.refuse_paste(cx, &raw) {
            return;
        }
        if raw.is_empty() {
            let b = cx.bounds(id);
            if let Some(f) = cx.paste_image.as_mut() {
                f(b.x + b.w / 2.0, b.y + b.h / 2.0);
            }
            return;
        }
        let clip: String = raw
            .chars()
            .filter_map(|r| match r {
                '\n' if multiline => Some('\n'),
                '\n' | '\t' => Some(' '),
                _ if (r as u32) < 0x20 || r as u32 == 0x7f => None,
                _ => Some(r),
            })
            .collect();
        if clip.is_empty() {
            return;
        }
        let (s, e) = self.sel_range();
        self.edit(cx, id, s, e, &clip);
    }

    /// Display string (masked when sensitive), cached as an Arc.
    pub(crate) fn display_value(&mut self) -> Arc<str> {
        if self.shown != self.value || self.shown_sensitive != self.sensitive {
            self.shown.clone_from(&self.value);
            self.shown_sensitive = self.sensitive;
            self.shown_arc = if self.sensitive {
                Arc::from("*".repeat(self.value.chars().count()))
            } else {
                Arc::from(self.value.as_str())
            };
        }
        self.shown_arc.clone()
    }

    /// Fills `self.xs` with the caret x for every rune boundary.
    fn boundary_xs(&mut self, cx: &Ui) {
        let f = self.font();
        let shown = self.display_value();
        let run = cx.measure(&f, &shown);
        let n = self.rune_len();
        rune_boundary_xs(&run, n, &mut self.xs);
    }

    fn x_at(&self, i: usize) -> f32 {
        self.xs[i.min(self.xs.len() - 1)]
    }

    pub(crate) fn blink_on(&self, cx: &Ui) -> bool {
        if cx.window_inactive() {
            return false;
        }
        let since = cx.now().saturating_duration_since(self.last_activity);
        since >= TF_BLINK_FOR || (since.as_nanos() / TF_BLINK.as_nanos()) % 2 == 0
    }

    /// Time until the caret next changes phase; zero when it holds still.
    pub fn blink_dur(&self, cx: &Ui) -> Duration {
        if cx.window_inactive() {
            return Duration::ZERO;
        }
        let since = cx.now().saturating_duration_since(self.last_activity);
        if since >= TF_BLINK_FOR {
            return Duration::ZERO;
        }
        let into = Duration::from_nanos((since.as_nanos() % TF_BLINK.as_nanos()) as u64);
        (TF_BLINK - into).min(TF_BLINK_FOR - since)
    }

    /// Whether the caret is a blinking caret (focused, no selection).
    pub fn wants_blink(&self) -> bool {
        self.focused && self.sel_start == self.sel_end
    }

    fn paint(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let m = metrics();
        let b = cx.bounds(id);
        let rad = radius_or(self.radius, m.radius_control);
        if cx.show_focus_ring(id) {
            paint_focus_ring(dl, b, rad);
        }
        let (border, bw) = if self.focused {
            (color(T::Accent), m.border_width * 1.5)
        } else {
            (color(T::ControlEdge), m.border_width)
        };
        dl.rect(b, color(T::PanelInset), RectOpts { radius: gfx::corner_radius(rad), border_width: bw, border_color: Some(border) });

        let font = self.font();
        let val = self.display_value();
        let run = cx.measure(&font, &val);
        rune_boundary_xs(&run, self.rune_len(), &mut self.xs);
        let pad = tf_pad_x();
        let inner_w = b.w - pad * 2.0;
        let text_h = run.ascent + run.descent;
        let text_y = b.y + (b.h - text_h) / 2.0;

        if self.focused {
            let caret_x = self.x_at(self.sel_end);
            if caret_x - self.scroll_x > inner_w {
                self.scroll_x = caret_x - inner_w;
            }
            if caret_x - self.scroll_x < 0.0 {
                self.scroll_x = caret_x;
            }
        }
        let text_x = b.x + pad - self.scroll_x;

        dl.push_clip(gfx::inset(b, 1.5));
        if self.value.is_empty() && !self.placeholder.is_empty() {
            dl.text(self.placeholder.clone(), b.x + pad, text_y, font.clone(), color(T::InkFaint));
        }
        let (s, e) = self.sel_range();
        if self.focused && s != e {
            let (x0, x1) = (self.x_at(s), self.x_at(e));
            dl.fill(
                gfx::r(text_x + x0 - 1.0, text_y - 1.0, x1 - x0 + 2.0, text_h + 2.0),
                gfx::with_alpha(color(T::Accent), 0.35),
                gfx::corner_radius(2.0),
            );
        }
        dl.text(val, text_x, text_y, font, color(T::Ink));
        if self.focused && s == e && self.blink_on(cx) {
            dl.fill(
                gfx::r(text_x + self.x_at(self.sel_end), text_y - 1.0, 1.5, text_h + 2.0),
                color(T::Accent),
                gfx::Corners::default(),
            );
        }
        dl.pop_clip();
    }

    fn rune_at_x(&self, x: f32) -> usize {
        nearest_boundary(&self.xs, x)
    }

    fn pointer_down(&mut self, cx: &mut Ui, id: WidgetId, x: f32, detail: i32) {
        self.boundary_xs(cx);
        let i = self.rune_at_x(x - (cx.bounds(id).x + tf_pad_x()) + self.scroll_x);
        if detail >= 3 {
            self.select_all(cx, id);
        } else if detail == 2 {
            let (s, e) = self.word_range_at(i.min(self.rune_len().saturating_sub(1)));
            self.sel_start = s;
            self.sel_end = e;
            self.anchor = s;
            self.touch(cx);
            cx.invalidate_widget(id);
        } else {
            self.sel_start = i;
            self.sel_end = i;
            self.anchor = i;
            self.touch(cx);
            cx.invalidate_widget(id);
        }
    }

    fn pointer_drag(&mut self, cx: &mut Ui, id: WidgetId, x: f32) {
        self.boundary_xs(cx);
        let i = self.rune_at_x(x - (cx.bounds(id).x + tf_pad_x()) + self.scroll_x);
        if self.sel_start != self.anchor || self.sel_end != i {
            self.sel_start = self.anchor;
            self.sel_end = i;
            self.touch(cx);
            cx.invalidate_widget(id);
        }
    }

    /// Go `UI.keyDown` Tab branch: OnTab(shift, value, caret).
    pub(crate) fn tab(&mut self, cx: &mut Ui, shift: bool) -> bool {
        let Some(f) = self.on_tab.clone() else { return false };
        f(cx, shift, &self.value, self.sel_end);
        true
    }

    pub(crate) fn nav(&mut self, cx: &mut Ui, dir: i32) -> bool {
        let Some(f) = self.on_nav.clone() else { return false };
        f(cx, dir);
        true
    }

    pub(crate) fn dismiss(&mut self, cx: &mut Ui) -> bool {
        if !self.nav_keys {
            return false;
        }
        let Some(f) = self.on_dismiss.clone() else { return false };
        f(cx);
        true
    }

    /// Go `TickIn` text branch: only a focused, collapsed caret blinks.
    pub(crate) fn caret_tick(&self, cx: &Ui) -> Option<Duration> {
        if !self.wants_blink() {
            return None;
        }
        let d = self.blink_dur(cx);
        (!d.is_zero()).then_some(d)
    }

    pub(crate) fn textbox_semantics(&self, fallback: &str) -> Semantic {
        let label = if self.placeholder.is_empty() { fallback.to_string() } else { self.placeholder.to_string() };
        Semantic {
            role: Role::Textbox,
            label,
            value: if self.sensitive { String::new() } else { self.value.clone() },
            ..Default::default()
        }
    }
}

impl Widget for TextField {
    fn intrinsic_size(&mut self, _cx: &mut Ui, _id: WidgetId) -> Size {
        let h = metrics().control_height.max((self.font_size * 1.7 + 0.5) as i32 as f32);
        Size { w: 220.0, h }
    }
    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }
    fn focusable(&self, cx: &Ui, id: WidgetId) -> bool {
        !cx.core(id).is_some_and(|c| c.disabled)
    }
    fn cursor(&self, _cx: &Ui, _id: WidgetId) -> &'static str {
        "text"
    }
    fn on_focus_change(&mut self, cx: &mut Ui, id: WidgetId, focused: bool) {
        self.focus_change(cx, id, focused);
    }
    fn on_char(&mut self, cx: &mut Ui, id: WidgetId, r: char) -> bool {
        self.char_input(cx, id, r)
    }
    fn on_key(&mut self, cx: &mut Ui, id: WidgetId, k: &Key) -> bool {
        self.key(cx, id, k)
    }
    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        self.paint(cx, id, dl);
    }
    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, x: f32, _y: f32, detail: i32) {
        self.pointer_down(cx, id, x, detail);
    }
    fn on_pointer_drag(&mut self, cx: &mut Ui, id: WidgetId, x: f32, _y: f32) {
        self.pointer_drag(cx, id, x);
    }
    fn semantics(&self, _cx: &Ui, _id: WidgetId) -> Option<Semantic> {
        Some(self.textbox_semantics("text field"))
    }
    fn blink_tick(&self, cx: &Ui, _id: WidgetId) -> Option<Duration> {
        self.caret_tick(cx)
    }
    fn note_tick(&mut self, cx: &mut Ui, id: WidgetId) {
        cx.mark_dirty(id);
    }
    fn on_window_active(&mut self, cx: &mut Ui, id: WidgetId, _active: bool) {
        self.touch(cx);
        cx.invalidate_widget(id);
    }
    fn text_input(&mut self) -> Option<&mut dyn TextInput> {
        Some(self)
    }
    fn text_input_ref(&self) -> Option<&dyn TextInput> {
        Some(self)
    }
}

impl TextInput for TextField {
    fn value(&self) -> &str {
        &self.value
    }
    fn placeholder(&self) -> &str {
        &self.placeholder
    }
    /// Rune indices, as in Go.
    fn selection(&self) -> (usize, usize) {
        (self.sel_start, self.sel_end)
    }
    fn multiline(&self) -> bool {
        false
    }
    fn sync_from_host(&mut self, cx: &mut Ui, id: WidgetId, value: &str, sel_start: usize, sel_end: usize, typed: bool) {
        TextField::sync_from_host(self, cx, id, value, sel_start, sel_end, typed)
    }
    fn select_all(&mut self, cx: &mut Ui, id: WidgetId) {
        TextField::select_all(self, cx, id)
    }
    fn force_clear(&mut self, cx: &mut Ui, id: WidgetId) {
        TextField::force_clear(self, cx, id)
    }
    fn on_tab(&mut self, cx: &mut Ui, _id: WidgetId, shift: bool) -> bool {
        self.tab(cx, shift)
    }
    fn nav_text(&self) -> bool {
        true
    }
    fn on_nav(&mut self, cx: &mut Ui, _id: WidgetId, dir: i32) -> bool {
        self.nav(cx, dir)
    }
    fn nav_dismiss(&mut self, cx: &mut Ui, _id: WidgetId) -> bool {
        self.dismiss(cx)
    }
}

// ---- shared text helpers (used by textarea, widgets, richtext) ----

/// Go's isWordRune: unicode.IsLetter || unicode.IsNumber || '_'.
#[inline]
pub(crate) fn is_word_rune(r: char) -> bool {
    r.is_alphabetic() || r.is_numeric() || r == '_'
}

/// Byte offset of rune index `i` in `s` (len when past the end).
#[inline]
pub(crate) fn byte_of_rune(s: &str, i: usize) -> usize {
    if i == 0 {
        return 0;
    }
    s.char_indices().nth(i).map_or(s.len(), |(b, _)| b)
}

/// runeBoundaryXs: x of each rune boundary 0..=rune_count, into `xs` (reused).
pub(crate) fn rune_boundary_xs(run: &Run, rune_count: usize, xs: &mut Vec<f32>) {
    xs.clear();
    xs.resize(rune_count + 1, f32::NAN);
    for g in &run.glyphs {
        let c = g.cluster as usize;
        if c <= rune_count && xs[c].is_nan() {
            xs[c] = g.x;
        }
    }
    xs[rune_count] = run.width;
    if xs[0].is_nan() {
        xs[0] = 0.0;
    }
    for i in 1..rune_count {
        if xs[i].is_nan() {
            xs[i] = xs[i - 1];
        }
    }
}

/// Index of the boundary nearest to `x` (first wins on ties).
pub(crate) fn nearest_boundary(xs: &[f32], x: f32) -> usize {
    let (mut best, mut best_d) = (0, f32::INFINITY);
    for (i, &bx) in xs.iter().enumerate() {
        let d = abs32(x - bx);
        if d < best_d {
            best_d = d;
            best = i;
        }
    }
    best
}

/// wordRangeAtByte: the run of word / non-word runes around byte `bo`.
pub(crate) fn word_range_at_byte(text: &str, bo: usize) -> (usize, usize) {
    if text.is_empty() {
        return (0, 0);
    }
    let mut bo = bo.min(text.len() - 1);
    while bo > 0 && !text.is_char_boundary(bo) {
        bo -= 1;
    }
    let r = text[bo..].chars().next().unwrap_or(' ');
    let target = is_word_rune(r);
    let (mut s, mut e) = (bo, bo);
    while let Some(pr) = text[..s].chars().next_back() {
        if is_word_rune(pr) != target {
            break;
        }
        s -= pr.len_utf8();
    }
    while let Some(nr) = text[e..].chars().next() {
        if is_word_rune(nr) != target {
            break;
        }
        e += nr.len_utf8();
    }
    if e == bo {
        e = bo + r.len_utf8();
    }
    (s, e)
}

/// The text a host edit inserted: common prefix/suffix stripped, invalid UTF-8 dropped.
pub(crate) fn inserted(old: &str, next: &str) -> String {
    let (o, n) = (old.as_bytes(), next.as_bytes());
    let mut p = 0;
    while p < o.len() && p < n.len() && o[p] == n[p] {
        p += 1;
    }
    let mut q = 0;
    while q < o.len() - p && q < n.len() - p && o[o.len() - 1 - q] == n[n.len() - 1 - q] {
        q += 1;
    }
    let mut out = String::new();
    for c in n[p..n.len() - q].utf8_chunks() {
        out.push_str(c.valid());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;
    use crate::textarea::TextArea;
    use crate::widgets::Panel;
    use std::cell::RefCell;

    fn km(n: &str) -> Key {
        Key { name: n.into(), meta: true, ..Default::default() }
    }

    /// Go `focusedField`.
    fn focused_field() -> (Ui, WidgetId) {
        let mut u = real_ui();
        let root = u.create(Panel::new());
        let tf = u.create(TextField::new());
        u.core_mut(tf).unwrap().frame = Some(gfx::r(10.0, 10.0, 200.0, 28.0));
        u.add(root, tf);
        u.set_root(root);
        u.build_frame(400.0, 300.0);
        u.focus_widget(tf);
        (u, tf)
    }

    fn set_activity(u: &mut Ui, id: WidgetId, ago: Duration) {
        let at = u.now() - ago;
        u.with::<TextField, _>(id, |t, _| t.last_activity = at);
    }

    fn blink_on(u: &mut Ui, id: WidgetId) -> bool {
        u.with::<TextField, _>(id, |t, cx| t.blink_on(cx)).unwrap()
    }

    #[test]
    fn caret_blink() {
        let (mut u, tf) = focused_field();
        let d = u.tick_in().expect("focused field in an active window wants a blink tick");
        assert!(d > Duration::ZERO && d <= TF_BLINK, "tick {d:?}");

        u.set_window_active(false);
        assert_eq!(u.tick_in(), None, "inactive window still asks for a tick");
        assert!(!blink_on(&mut u, tf), "inactive window still paints the caret");

        set_activity(&mut u, tf, TF_BLINK * 3 / 2);
        u.set_window_active(true);
        assert!(blink_on(&mut u, tf), "reactivation should show the caret solid");
        let d = u.tick_in().expect("reactivated window restarts the blink");
        assert!(d > Duration::ZERO && d <= TF_BLINK);
    }

    #[test]
    fn caret_idle() {
        let (mut u, tf) = focused_field();
        set_activity(&mut u, tf, TF_BLINK_FOR - Duration::from_millis(100));
        let d = u.tick_in().expect("just before the cutoff");
        assert!(d > Duration::ZERO && d <= Duration::from_millis(100), "tick {d:?}");

        set_activity(&mut u, tf, TF_BLINK_FOR + TF_BLINK);
        assert_eq!(u.tick_in(), None, "idle past the cutoff still ticks");
        assert!(blink_on(&mut u, tf), "a settled caret should hold solid");

        u.char_input('x');
        let d = u.tick_in().expect("typing restarts the blink");
        assert!(d > Duration::ZERO && d <= TF_BLINK);
    }

    fn paste_fixture(area: bool) -> (Ui, WidgetId, Rc<RefCell<String>>, Rc<RefCell<i32>>) {
        let mut u = real_ui();
        let id = if area { u.create(TextArea::new()) } else { u.create(TextField::new()) };
        u.set_root(id);
        u.focus_widget(id);
        let clip = Rc::new(RefCell::new(String::from("hello")));
        let c2 = clip.clone();
        u.read_clipboard = Some(Box::new(move || c2.borrow().clone()));
        let images = Rc::new(RefCell::new(0));
        let i2 = images.clone();
        u.paste_image = Some(Box::new(move |_, _| {
            *i2.borrow_mut() += 1;
            true
        }));
        (u, id, clip, images)
    }

    fn value_of(u: &mut Ui, id: WidgetId) -> String {
        u.with_widget(id, |w, _| w.text_input_ref().unwrap().value().to_string()).unwrap()
    }

    #[test]
    fn field_and_area_paste() {
        for area in [false, true] {
            let (mut u, id, clip, images) = paste_fixture(area);
            u.key_down(&km("v"));
            assert_eq!((value_of(&mut u, id).as_str(), *images.borrow()), ("hello", 0), "with text (area={area})");
            clip.borrow_mut().clear();
            u.key_down(&km("v"));
            assert_eq!((value_of(&mut u, id).as_str(), *images.borrow()), ("hello", 1), "without text (area={area})");
        }
    }

    #[test]
    fn paste_filters_controls() {
        for (area, want) in [(false, "a b c"), (true, "a b\nc")] {
            let (mut u, id, clip, _) = paste_fixture(area);
            *clip.borrow_mut() = "a\tb\nc\u{7}".into();
            u.key_down(&km("v"));
            assert_eq!(value_of(&mut u, id), want);
        }
    }

    #[test]
    fn large_paste() {
        let (mut u, id, clip, _) = paste_fixture(true);
        u.with::<TextArea, _>(id, |t, _| t.value = "ab".into());
        let got: Rc<RefCell<Vec<String>>> = Rc::default();
        let g2 = got.clone();
        u.with::<TextArea, _>(id, |t, _| t.on_large_paste = Some(Rc::new(move |_, s: &str| g2.borrow_mut().push(s.into()))));
        *clip.borrow_mut() = "x".repeat(max_paste());
        u.key_down(&km("v"));
        assert_eq!((value_of(&mut u, id).len(), got.borrow().len()), (max_paste() + 2, 0), "at the limit");

        u.with::<TextArea, _>(id, |t, _| t.value = "ab".into());
        clip.borrow_mut().push_str("\ty");
        u.key_down(&km("v"));
        let c = clip.borrow().clone();
        assert_eq!(value_of(&mut u, id), "ab");
        assert_eq!(*got.borrow(), vec![c.clone()]);

        u.host_text = true;
        u.with::<TextArea, _>(id, |t, cx| t.sync_from_host(cx, id, &format!("a{c}b"), 1, 1, false));
        assert_eq!(value_of(&mut u, id), "ab");
        assert_eq!(got.borrow().len(), 2);
        assert_eq!(got.borrow()[1], c);
    }

    #[test]
    fn field_submit() {
        let (mut u, tf) = focused_field();
        let commits: Rc<RefCell<Vec<String>>> = Rc::default();
        let submits: Rc<RefCell<Vec<String>>> = Rc::default();
        let (c2, s2) = (commits.clone(), submits.clone());
        u.with::<TextField, _>(tf, |t, _| {
            t.on_commit = Some(Rc::new(move |_, v: &str| c2.borrow_mut().push(v.into())));
            t.on_submit = Some(Rc::new(move |_, v: &str| s2.borrow_mut().push(v.into())));
        });
        type_text(&mut u, "hi");
        key(&mut u, "Enter");
        key(&mut u, "Enter");
        u.char_input('!');
        u.set_focus(None, false);
        assert_eq!(*submits.borrow(), vec!["hi", "hi"]);
        assert_eq!(*commits.borrow(), vec!["hi", "hi!"], "changed-only, blur included");
    }

    #[test]
    fn area_submit() {
        let mut u = real_ui();
        let ta = u.create(TextArea::new());
        u.set_root(ta);
        u.focus_widget(ta);
        let submits: Rc<RefCell<Vec<String>>> = Rc::default();
        let s2 = submits.clone();
        u.with::<TextArea, _>(ta, |t, _| t.on_submit = Some(Rc::new(move |_, v: &str| s2.borrow_mut().push(v.into()))));
        u.char_input('a');
        key(&mut u, "Enter");
        key_with(&mut u, km("Enter"));
        assert_eq!(*submits.borrow(), vec!["a\n"], "one submit, after the newline");
    }

    #[test]
    fn bare_keys() {
        let mut u = real_ui();
        let root = u.create(Panel::new());
        let tf = u.create(TextField::new());
        u.core_mut(tf).unwrap().frame = Some(gfx::r(10.0, 10.0, 200.0, 28.0));
        u.add(root, tf);
        u.set_root(root);
        u.build_frame(400.0, 300.0);
        let got: Rc<RefCell<Vec<i32>>> = Rc::default();
        u.key_combos.insert("j".into(), 1);
        u.key_combos.insert("cmd+k".into(), 2);
        let g2 = got.clone();
        u.on_key_combo = Some(Rc::new(move |_, id| g2.borrow_mut().push(id)));
        key(&mut u, "j");
        u.focus_widget(tf);
        key(&mut u, "j");
        key_with(&mut u, Key { name: "k".into(), meta: true, ..Default::default() });
        assert_eq!(*got.borrow(), vec![1, 2], "j before focus, then cmd+k only");
    }

    #[test]
    fn escape_composer() {
        let mut u = real_ui();
        let root = u.create(Panel::new());
        let mut ta = TextArea::new();
        ta.enter_sends = true;
        let a = u.create(ta);
        u.core_mut(a).unwrap().frame = Some(gfx::r(10.0, 10.0, 200.0, 60.0));
        u.add(root, a);
        u.set_root(root);
        u.build_frame(400.0, 300.0);
        let got: Rc<RefCell<Vec<i32>>> = Rc::default();
        u.key_combos.insert("escape".into(), 1);
        let g2 = got.clone();
        u.on_key_combo = Some(Rc::new(move |_, id| g2.borrow_mut().push(id)));
        u.focus_widget(a);
        type_text(&mut u, "draft");
        key(&mut u, "Escape");
        assert!(!u.is_focused(a));
        assert_eq!(value_of(&mut u, a), "draft");
        assert!(got.borrow().is_empty());
        key(&mut u, "Escape");
        assert_eq!(got.borrow().len(), 1, "second escape fires the combo");
    }

    #[test]
    fn escape_reverts_field() {
        let (mut u, tf) = focused_field();
        type_text(&mut u, "x");
        assert!(key(&mut u, "Escape"));
        assert_eq!(value_of(&mut u, tf), "");
        assert!(u.is_focused(tf), "the revert consumed escape");
    }

    #[test]
    fn editing_keys() {
        let (mut u, tf) = focused_field();
        type_text(&mut u, "foo bar");
        key_with(&mut u, Key { name: "Backspace".into(), alt: true, ..Default::default() });
        assert_eq!(value_of(&mut u, tf), "foo ");
        key_with(&mut u, km("z"));
        assert_eq!(value_of(&mut u, tf), "foo bar", "undo the word delete");
        key_with(&mut u, km("z"));
        assert_eq!(value_of(&mut u, tf), "", "typing coalesced into one step");
        key_with(&mut u, Key { name: "z".into(), meta: true, shift: true, ..Default::default() });
        assert_eq!(value_of(&mut u, tf), "foo bar");
        key_with(&mut u, Key { name: "Left".into(), alt: true, ..Default::default() });
        key_with(&mut u, Key { name: "Left".into(), alt: true, shift: true, ..Default::default() });
        let sel = u.with_widget(tf, |w, _| w.text_input_ref().unwrap().selection()).unwrap();
        assert_eq!(sel, (4, 0));
        let written: Rc<RefCell<Vec<String>>> = Rc::default();
        let w2 = written.clone();
        u.write_clipboard = Some(Box::new(move |s| w2.borrow_mut().push(s.into())));
        key_with(&mut u, km("x"));
        assert_eq!(*written.borrow(), vec!["foo "]);
        assert_eq!(value_of(&mut u, tf), "bar");
        key_with(&mut u, Key { name: "Backspace".into(), meta: true, ..Default::default() });
        assert_eq!(value_of(&mut u, tf), "bar", "caret at 0: nothing before it");
        key(&mut u, "End");
        key_with(&mut u, Key { name: "Backspace".into(), meta: true, ..Default::default() });
        assert_eq!(value_of(&mut u, tf), "");
    }

    #[test]
    fn host_text_mode() {
        let (mut u, tf) = focused_field();
        u.host_text = true;
        u.char_input('x');
        assert_eq!(value_of(&mut u, tf), "", "host owns editing");
        u.sync_text("héllo", 2, 2, true);
        let sel = u.with_widget(tf, |w, _| w.text_input_ref().unwrap().selection()).unwrap();
        assert_eq!((value_of(&mut u, tf).as_str(), sel), ("héllo", (2, 2)));
        assert!(!key(&mut u, "Left"), "host handles navigation");
    }

    #[test]
    fn click_places_caret_and_selects() {
        let (mut u, tf) = focused_field();
        type_text(&mut u, "foo bar");
        // text starts at x = 10 + pad 10; 7px per rune
        u.with_widget(tf, |w, cx| w.on_pointer_down(cx, tf, 20.0 + 7.0 * 2.0 + 1.0, 20.0, 1));
        assert_eq!(u.with_widget(tf, |w, _| w.text_input_ref().unwrap().selection()).unwrap(), (2, 2));
        u.with_widget(tf, |w, cx| w.on_pointer_down(cx, tf, 20.0 + 7.0 * 5.0, 20.0, 2));
        assert_eq!(u.with_widget(tf, |w, _| w.text_input_ref().unwrap().selection()).unwrap(), (4, 7));
        u.with_widget(tf, |w, cx| w.on_pointer_down(cx, tf, 20.0, 20.0, 3));
        assert_eq!(u.with_widget(tf, |w, _| w.text_input_ref().unwrap().selection()).unwrap(), (0, 7));
    }

    #[test]
    fn inserted_strips_common() {
        assert_eq!(inserted("ab", "aXYb"), "XY");
        assert_eq!(inserted("aé", "aéé"), "é");
        assert_eq!(inserted("é", "éè"), "è");
    }

    #[test]
    fn word_range_bytes() {
        assert_eq!(word_range_at_byte("foo bar", 5), (4, 7));
        assert_eq!(word_range_at_byte("foo  bar", 3), (3, 5));
        assert_eq!(word_range_at_byte("", 3), (0, 0));
    }

    #[test]
    fn boundary_xs_fill() {
        let run = Run {
            glyphs: vec![
                crate::run::Placed { x: 0.0, cluster: 0, ..Default::default() },
                crate::run::Placed { x: 7.0, cluster: 2, ..Default::default() },
            ],
            width: 14.0,
            ..Default::default()
        };
        let mut xs = Vec::new();
        rune_boundary_xs(&run, 3, &mut xs);
        assert_eq!(xs, vec![0.0, 0.0, 7.0, 14.0]);
        assert_eq!(nearest_boundary(&xs, 6.0), 2);
    }
}
