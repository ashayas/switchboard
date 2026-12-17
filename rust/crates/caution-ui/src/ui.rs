//! Port of terminal/ui/ui.go: the `Ui` (Go `UI`) — owns the widget arena,
//! builds frames (layout → animate → paint with retained reuse), and routes
//! input (pointer, wheel, keys, chars, focus, tooltips, selection).

use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use caution_gfx::{self as gfx, Color, DisplayList, Font, FontOpts, Rect, RectOpts};

use crate::metrics::metrics;
use crate::run::Run;
use crate::theme::{self, T};
use crate::tree::Tree;
use crate::widget::{contains, ease_out, Callback, Key, Size, WidgetId, CULL_MARGIN};

/// Text measurement: shape `s` in font `f` (Go `UI.Measure`). Shared with the
/// display list's measure hook, hence Arc + Send + Sync.
pub type MeasureFn = Arc<dyn Fn(&Font, &str) -> Arc<Run> + Send + Sync>;

static WARNED: OnceLock<Mutex<HashSet<(String, String)>>> = OnceLock::new();

/// Go `WarnOnce`.
pub fn warn_once(what: &str, value: &str) {
    let set = WARNED.get_or_init(|| Mutex::new(HashSet::new()));
    let mut s = set.lock().unwrap_or_else(|e| e.into_inner());
    if s.insert((what.to_string(), value.to_string())) {
        eprintln!("caution: {what} {value:?}");
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextSelection {
    pub owner: WidgetId,
    pub start: i32,
    pub end: i32,
}

/// Go `TextState` (host text-input bridge, e.g. IME / mobile keyboards).
/// `sel_start` and `sel_end` are character (rune) indices, matching Go `selStart`/`selEnd`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextState {
    pub value: String,
    pub placeholder: String,
    pub sel_start: usize,
    pub sel_end: usize,
    pub multiline: bool,
    pub bounds: Rect,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Motion {
    #[default]
    System,
    Full,
    Reduced,
}

pub(crate) const THEME_TWEEN_DUR: Duration = Duration::from_millis(180);
pub(crate) const SLIDE_DUR: Duration = Duration::from_millis(160);
pub(crate) const FADE_DUR: Duration = Duration::from_millis(200);
pub(crate) const TIP_DELAY: Duration = Duration::from_millis(600);
pub(crate) const EDGE_SCROLL_TICK: Duration = Duration::from_millis(16);
pub(crate) const DOUBLE_CLICK: Duration = Duration::from_millis(450);

pub(crate) struct ThemeTween {
    start: Instant,
    targets: Vec<String>,
    from: Vec<Color>,
    to: Vec<Color>,
}

#[derive(Default)]
pub(crate) struct LastDown {
    t: Option<Instant>,
    x: f32,
    y: f32,
    count: i32,
    target: Option<WidgetId>,
}

pub struct Ui {
    pub(crate) tree: Tree,

    pub root: Option<WidgetId>,
    pub overlay: Option<WidgetId>,
    pub banner: Option<WidgetId>,
    /// MenuBar widget (menubar.rs, ui-overlay). `menubar_shown` is Go `MenuBar.shown`.
    pub menubar: Option<WidgetId>,
    pub menubar_shown: bool,
    pub menu_auto_hide: bool,

    pub measure: Option<MeasureFn>,
    pub on_invalidate: Option<Box<dyn FnMut()>>,
    pub set_cursor: Option<Box<dyn FnMut(&str)>>,
    pub write_clipboard: Option<Box<dyn FnMut(&str)>>,
    pub save_file: Option<Box<dyn FnMut(&str, &[u8])>>,
    pub read_clipboard: Option<Box<dyn FnMut() -> String>>,
    pub paste_image: Option<Box<dyn FnMut(f32, f32) -> bool>>,
    pub image_ready: Option<Box<dyn FnMut(&str) -> bool>>,
    pub host_text: bool,

    pub key_combos: HashMap<String, i32>,
    pub on_key_combo: Option<Rc<dyn Fn(&mut Ui, i32)>>,
    pub on_aux: Option<Rc<dyn Fn(&mut Ui, i32)>>,
    pub on_input: Option<Callback>,

    pub sounds: HashMap<String, String>,
    pub play_sound: Option<Box<dyn FnMut(&str)>>,

    pub(crate) hovered: Option<WidgetId>,
    pub(crate) ptr_x: f32,
    pub(crate) ptr_y: f32,
    pub(crate) ptr_seen: bool,
    pub(crate) active: Option<WidgetId>,
    pub(crate) focused: Option<WidgetId>,
    pub(crate) focus_ring: bool,
    pub(crate) click_focus: bool,
    pub(crate) window_inactive: bool,
    pub(crate) sel: Option<TextSelection>,
    pub(crate) edge_scroll: Option<WidgetId>,
    pub(crate) drag_x: f32,
    pub(crate) drag_y: f32,
    pub(crate) right_glass: Option<WidgetId>,
    pub(crate) button_down: Option<WidgetId>,

    pub(crate) tip_w: Option<WidgetId>,
    pub(crate) tip_text: String,
    pub(crate) tip_x: f32,
    pub(crate) tip_y: f32,
    pub(crate) tip_at: Option<Instant>,

    pub(crate) veils: Vec<WidgetId>,
    pub(crate) eat_up: bool,
    pub(crate) eat_char: bool,

    pub(crate) tween: Option<ThemeTween>,

    pub(crate) structural: bool,
    pub(crate) animating: bool,
    pub(crate) sliding: bool,
    pub(crate) frame_at: Option<Instant>,
    pub(crate) in_new: bool,
    pub(crate) in_no_fade: bool,

    pub(crate) motion: Motion,
    pub(crate) system_reduced: bool,

    pub(crate) last_down: LastDown,

    pub(crate) last_w: f32,
    pub(crate) last_h: f32,

    /// Double-buffered frames: `cur` is built, `prev` is the last built frame
    /// (source of retained-command reuse).
    pub(crate) cur: DisplayList,
    pub(crate) prev: DisplayList,
    pub(crate) has_prev: bool,
    pub(crate) same_as_prev: bool,
    pub(crate) prev_root: Option<WidgetId>,
    pub(crate) reuse_ok: bool,
    pub(crate) full: bool,
    pub(crate) reused: usize,

    pub(crate) layout_all: bool,

    pub(crate) dpr: f32,
    pub(crate) measure_epoch: i32,

    pub(crate) sem_seq: i32,

    /// Test/bench clock override (None = Instant::now()).
    pub(crate) now_override: Option<Instant>,
}

impl Default for Ui {
    fn default() -> Self {
        Self::new()
    }
}

fn guard_input(what: &str, f: impl FnOnce()) {
    if let Err(e) = catch_unwind(AssertUnwindSafe(f)) {
        let msg = e
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| e.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        eprintln!("caution terminal: panic in {what} input: {msg}");
    }
}

pub(crate) fn ceil32(v: f32) -> f32 {
    v.ceil()
}

impl Ui {
    pub fn new() -> Self {
        Ui {
            tree: Tree::default(),
            root: None,
            overlay: None,
            banner: None,
            menubar: None,
            menubar_shown: false,
            menu_auto_hide: false,
            measure: None,
            on_invalidate: None,
            set_cursor: None,
            write_clipboard: None,
            save_file: None,
            read_clipboard: None,
            paste_image: None,
            image_ready: None,
            host_text: false,
            key_combos: HashMap::new(),
            on_key_combo: None,
            on_aux: None,
            on_input: None,
            sounds: HashMap::new(),
            play_sound: None,
            hovered: None,
            ptr_x: 0.0,
            ptr_y: 0.0,
            ptr_seen: false,
            active: None,
            focused: None,
            focus_ring: false,
            click_focus: false,
            window_inactive: false,
            sel: None,
            edge_scroll: None,
            drag_x: 0.0,
            drag_y: 0.0,
            right_glass: None,
            button_down: None,
            tip_w: None,
            tip_text: String::new(),
            tip_x: 0.0,
            tip_y: 0.0,
            tip_at: None,
            veils: Vec::new(),
            eat_up: false,
            eat_char: false,
            tween: None,
            structural: false,
            animating: false,
            sliding: false,
            frame_at: None,
            in_new: false,
            in_no_fade: false,
            motion: Motion::System,
            system_reduced: false,
            last_down: LastDown::default(),
            last_w: 0.0,
            last_h: 0.0,
            cur: DisplayList::default(),
            prev: DisplayList::default(),
            has_prev: false,
            same_as_prev: false,
            prev_root: None,
            reuse_ok: false,
            full: false,
            reused: 0,
            layout_all: false,
            dpr: 0.0,
            measure_epoch: 0,
            sem_seq: 0,
            now_override: None,
        }
    }

    #[inline]
    pub(crate) fn now(&self) -> Instant {
        self.now_override.unwrap_or_else(Instant::now)
    }

    /// Pin the clock (tests/benches); None restores real time.
    pub fn set_clock(&mut self, at: Option<Instant>) {
        self.now_override = at;
    }

    // ------------------------------------------------------------------
    // measurement

    /// Shape `s` (Go `u.Measure(f, s)`). Without a measurer returns an empty run.
    pub fn measure(&self, f: &Font, s: &str) -> Arc<Run> {
        match &self.measure {
            Some(m) => m(f, s),
            None => Arc::new(Run::default()),
        }
    }

    pub fn glyph_available(&self, f: &Font, s: &str) -> bool {
        let run = self.measure(f, s);
        run.glyphs.first().is_some_and(|g| g.gid != 0)
    }

    pub fn measure_epoch(&self) -> i32 {
        self.measure_epoch
    }

    pub fn note_dpr(&mut self, dpr: f32) {
        if dpr > 0.0 && dpr != self.dpr {
            self.dpr = dpr;
            self.measure_epoch += 1;
            self.full = true;
        }
    }

    pub fn reused(&self) -> usize {
        self.reused
    }

    pub fn view_h(&self) -> f32 {
        self.last_h
    }
    pub fn view_w(&self) -> f32 {
        self.last_w
    }

    // ------------------------------------------------------------------
    // invalidation / damage

    pub fn invalidate_all(&mut self) {
        self.full = true;
        self.wake();
    }

    /// Go `UI.Damage`: mark `w` dirty (repaint + relayout path) and wake.
    pub fn damage(&mut self, w: Option<WidgetId>) {
        if let Some(w) = w {
            self.mark_dirty(w);
        }
        self.wake();
    }

    pub(crate) fn wake(&mut self) {
        if let Some(f) = self.on_invalidate.as_mut() {
            f();
        }
    }

    /// Go `Core.InvalidateWidget`: needs repaint + relayout of its ancestors; wakes.
    pub fn invalidate_widget(&mut self, id: WidgetId) {
        self.mark_dirty(id);
        self.wake();
    }

    /// Clear `anim_clean` on `id` and its ancestors up to the root.
    #[inline]
    pub(crate) fn invalidate_anim(&mut self, id: WidgetId) {
        let mut cur = Some(id);
        while let Some(w) = cur {
            let Some(c) = self.tree.core_mut(w) else { return };
            if !c.anim_clean {
                return;
            }
            c.anim_clean = false;
            cur = c.parent;
        }
    }

    /// Go `Core.markDirty` (no wake).
    pub fn mark_dirty(&mut self, id: WidgetId) {
        if let Some(c) = self.tree.core_mut(id) {
            c.dirty = true;
        }
        self.invalidate_anim(id);
        self.invalidate_layout(id);
    }

    /// Go `Core.InvalidateLayout`: mark `id` and ancestors layout-dirty.
    pub fn invalidate_layout(&mut self, id: WidgetId) {
        let mut cur = Some(id);
        while let Some(w) = cur {
            let Some(c) = self.tree.core_mut(w) else { return };
            if c.layout_dirty {
                return;
            }
            c.layout_dirty = true;
            cur = c.parent;
        }
    }

    pub fn note_structural(&mut self) {
        self.structural = true;
    }

    pub fn remeasure(&mut self) {
        self.measure_epoch += 1;
        self.invalidate_all();
    }

    /// Go `UI.ApplyMetrics`.
    pub fn apply_metrics<'a>(&mut self, tokens: impl IntoIterator<Item = (&'a str, f64)>) {
        crate::metrics::apply_metric_tokens(tokens);
        self.remeasure();
    }

    // ------------------------------------------------------------------
    // per-node requests (Go Core methods that need the UI)

    pub fn request_focus(&mut self, id: WidgetId) {
        if let Some(c) = self.core_mut(id) {
            c.wants_focus = true;
        }
        self.invalidate_widget(id);
    }

    pub fn request_reveal(&mut self, id: WidgetId) {
        if let Some(c) = self.core_mut(id) {
            c.wants_reveal = true;
        }
        self.invalidate_widget(id);
    }

    pub(crate) fn take_requests(&mut self, id: WidgetId) {
        let Some(c) = self.core_mut(id) else { return };
        let (wf, wr) = (c.wants_focus, c.wants_reveal);
        if wf {
            c.wants_focus = false;
        }
        if wr {
            c.wants_reveal = false;
        }
        if wf {
            if self.focusable(id) {
                self.focus_widget(id);
            }
            self.reveal_widget(id);
        }
        if wr {
            self.reveal_widget(id);
        }
    }

    /// Go `Core.SetDisabled`.
    pub fn set_disabled(&mut self, id: WidgetId, on: bool) {
        let Some(c) = self.core_mut(id) else { return };
        if c.disabled == on {
            return;
        }
        c.disabled = on;
        self.invalidate_widget(id);
        if on {
            if self.focused == Some(id) {
                self.set_focus(None, false);
            }
            if self.active == Some(id) {
                self.active = None;
            }
            if self.hovered == Some(id) {
                self.hovered = None;
                self.with_widget(id, |w, cx| w.on_hover_change(cx, id, false));
            }
        }
    }

    /// Go `Core.sound`: play `token` unless the node overrides it ("none" mutes).
    pub fn widget_sound(&mut self, id: WidgetId, token: &str) {
        let tok = match self.core(id).map(|c| c.sound_token.as_str()) {
            Some("none") => return,
            Some("") | None => token.to_string(),
            Some(t) => t.to_string(),
        };
        self.sound(&tok);
    }

    pub fn start_fade_out(&mut self, id: WidgetId, d: Duration) {
        let Some(c) = self.core_mut(id) else { return };
        if c.fade_out {
            return;
        }
        c.fade_out = true;
        c.fade_for = d;
        c.fade_r = 1.0;
        self.invalidate_widget(id);
    }

    pub fn start_slide_out(&mut self, id: WidgetId, d: Duration) {
        let Some(c) = self.core_mut(id) else { return };
        if c.slide_out {
            return;
        }
        c.slide_out = true;
        c.slide_for = d;
        c.slide_r = 1.0;
        self.invalidate_widget(id);
    }

    // ------------------------------------------------------------------
    // dispatch helpers (call a widget method from outside the widget)

    pub fn focusable(&self, id: WidgetId) -> bool {
        self.widget(id).is_some_and(|w| w.focusable(self, id))
    }
    pub fn interactive(&self, id: WidgetId) -> bool {
        self.widget(id).is_some_and(|w| w.interactive(self, id))
    }
    pub fn semantics_of(&self, id: WidgetId) -> Option<crate::semantics::Semantic> {
        self.widget(id).and_then(|w| w.semantics(self, id))
    }
    pub fn cursor_of_widget(&self, id: WidgetId) -> &'static str {
        self.widget(id).map(|w| w.cursor(self, id)).unwrap_or("")
    }
    pub fn hit_test(&mut self, id: WidgetId, x: f32, y: f32) -> Option<WidgetId> {
        self.with_widget(id, |w, cx| w.hit_test(cx, id, x, y)).flatten()
    }
    /// Kids of `id`, topmost (last) first; first hit wins.
    pub fn hit_test_kids(&mut self, id: WidgetId, x: f32, y: f32) -> Option<WidgetId> {
        let mut i = self.kid_count(id);
        while i > 0 {
            i -= 1;
            if let Some(k) = self.kid(id, i) {
                if let Some(h) = self.hit_test(k, x, y) {
                    return Some(h);
                }
            }
        }
        None
    }
    fn is_text_input(&self, id: Option<WidgetId>) -> bool {
        id.and_then(|i| self.widget(i)).is_some_and(|w| w.text_input_ref().is_some())
    }
    fn scrollable(&self, id: WidgetId) -> bool {
        self.widget(id).is_some_and(|w| w.scrollable(self, id))
    }
    pub fn scroll_by(&mut self, id: WidgetId, dy: f32) {
        self.with_widget(id, |w, cx| w.scroll_by(cx, id, dy));
    }

    // ------------------------------------------------------------------
    // layout (Go sizeOf / heightAt / Core.LayoutInto / layoutSubtree)

    #[inline]
    pub fn intrinsic_size(&mut self, id: WidgetId) -> Size {
        self.with_widget(id, |w, cx| w.intrinsic_size(cx, id)).unwrap_or_default()
    }

    #[inline]
    pub fn height_for_width(&mut self, id: WidgetId, w: f32) -> Option<f32> {
        let slot = self.tree.slot(id)?;
        if slot.flags & crate::tree::W_MAY_WRAP == 0 {
            return None;
        }
        self.with_widget(id, |wd, cx| wd.height_for_width(cx, id, w)).flatten()
    }

    /// Dispatch `Widget::min_content_width`.
    pub fn min_content_width(&mut self, id: WidgetId) -> Option<f32> {
        self.with_widget(id, |w, cx| w.min_content_width(cx, id)).flatten()
    }

    /// Go `sizeOf`: explicit Width/Height override the intrinsic size.
    #[inline]
    pub fn size_of(&mut self, id: WidgetId) -> Size {
        let Some(slot) = self.tree.slot(id) else { return Size::default() };
        let c = &slot.core;
        let (cw, ch) = (c.width, c.height);
        if let (Some(w), Some(h)) = (cw, ch) {
            return Size { w, h };
        }
        if slot.flags & crate::tree::W_CUSTOM_INTRINSIC == 0 {
            return c.explicit_size();
        }
        let mut s = self.intrinsic_size(id);
        if let Some(w) = cw {
            s.w = w;
        }
        if let Some(h) = ch {
            s.h = h;
        }
        s
    }

    /// Go `heightAt`.
    #[inline]
    pub fn height_at(&mut self, id: WidgetId, w: f32, fallback: f32) -> f32 {
        let Some(slot) = self.tree.slot(id) else { return fallback };
        if let Some(h) = slot.core.height {
            return h;
        }
        if slot.flags & crate::tree::W_MAY_WRAP == 0 {
            return fallback;
        }
        self.with_widget(id, |wd, cx| wd.height_for_width(cx, id, w.max(0.0))).flatten().unwrap_or(fallback)
    }

    /// Go `Core.LayoutInto`: anchors / frame / origin placement of every kid into `p`.
    pub fn layout_into(&mut self, id: WidgetId, p: Rect) {
        let n = self.kid_count(id);
        for i in 0..n {
            let Some(k) = self.kid(id, i) else { continue };
            // The intrinsic size is computed lazily: anchors and HeightForWidth
            // often override it, and for containers it is a full subtree walk.
            // (intrinsic_size has no observable side effects, so this matches Go.)
            let Some(c) = self.core(k) else { continue };
            let (anchors, frame, ew, eh) = (c.anchors, c.frame, c.width, c.height);
            let mut sz: Option<Size> = None;
            let (w, mut h): (f32, f32);
            let (x, y);
            if let Some(a) = anchors {
                macro_rules! size {
                    () => {
                        *sz.get_or_insert_with(|| self.size_of(k))
                    };
                }
                let sw = |me: &mut Self, sz: &mut Option<Size>| match ew {
                    Some(v) => v,
                    None => sz.get_or_insert_with(|| me.size_of(k)).w,
                };
                if let (Some(l), Some(r)) = (a.left, a.right) {
                    x = p.x + l;
                    w = (p.w - l - r).max(0.0);
                } else if let Some(l) = a.left {
                    x = p.x + l;
                    w = sw(self, &mut sz).min(p.w - l).max(0.0);
                } else if let Some(r) = a.right {
                    w = sw(self, &mut sz).min(p.w - r).max(0.0);
                    x = p.x + p.w - r - w;
                } else if let Some(cx) = a.center_x {
                    w = sw(self, &mut sz);
                    x = p.x + (p.w - w) / 2.0 + cx;
                } else {
                    w = sw(self, &mut sz);
                    x = p.x;
                }
                if let (Some(t), Some(b)) = (a.top, a.bottom) {
                    y = p.y + t;
                    h = (p.h - t - b).max(0.0);
                } else {
                    h = match eh {
                        Some(v) => v,
                        None => match self.height_for_width(k, w) {
                            Some(hh) => hh,
                            None => size!().h,
                        },
                    };
                    if let Some(t) = a.top {
                        y = p.y + t;
                        h = h.min(p.h - t).max(0.0);
                    } else if let Some(b) = a.bottom {
                        h = h.min(p.h - b).max(0.0);
                        y = p.y + p.h - b - h;
                    } else if let Some(cy) = a.center_y {
                        y = p.y + (p.h - h) / 2.0 + cy;
                    } else {
                        y = p.y;
                    }
                }
            } else if let Some(f) = frame {
                x = p.x + f.x;
                y = p.y + f.y;
                w = f.w;
                h = f.h;
            } else {
                let s = self.size_of(k);
                w = s.w;
                h = s.h;
                x = p.x;
                y = p.y;
            }
            self.set_bounds(k, gfx::r(x, y, w, h));
            self.layout_subtree(k);
        }
    }

    #[inline]
    pub fn set_bounds(&mut self, id: WidgetId, r: Rect) {
        let changed = match self.tree.core_mut(id) {
            Some(c) => {
                let ch = c.bounds != r;
                c.bounds = r;
                ch
            }
            None => false,
        };
        if changed {
            self.invalidate_anim(id);
        }
    }

    /// Go `layoutSubtree`: lay out `id`'s kids unless it is clean and its bounds
    /// are unchanged since the last layout (and no full relayout is pending).
    #[inline]
    pub fn layout_subtree(&mut self, id: WidgetId) {
        let layout_all = self.layout_all;
        let Some(slot) = self.tree.slot_mut(id) else { return };
        let c = &mut slot.core;
        if !layout_all && c.laid_out && !c.layout_dirty && c.laid_out_at == c.bounds {
            return;
        }
        if slot.flags & crate::tree::W_CUSTOM_LAYOUT == 0 {
            if c.kids.is_empty() {
                c.laid_out = true;
                c.laid_out_at = c.bounds;
                c.layout_dirty = false;
                return;
            }
            let b = c.bounds;
            self.layout_into(id, b);
        } else {
            self.with_widget(id, |w, cx| w.layout_children(cx, id));
        }
        if let Some(c) = self.tree.core_mut(id) {
            c.laid_out = true;
            c.laid_out_at = c.bounds;
            c.layout_dirty = false;
        }
    }

    // ------------------------------------------------------------------
    // painting

    /// Paint `id` (and its subtree) into `dl`; `old_base` is its command offset
    /// in the previous frame or -1.
    #[inline]
    pub fn paint_tree(&mut self, id: WidgetId, dl: &mut DisplayList, old_base: i32) {
        if self.try_reuse(id, dl, old_base) {
            return;
        }
        self.with_widget(id, |w, cx| w.paint_tree(cx, id, dl, old_base));
    }

    /// Retained reuse: copy this node's commands from the previous frame if it
    /// is clean and under the same clip. Returns true if reused.
    #[inline]
    pub fn try_reuse(&mut self, id: WidgetId, dl: &mut DisplayList, old_base: i32) -> bool {
        if !self.reuse_ok || old_base < 0 {
            return false;
        }
        let Some(c) = self.tree.core(id) else { return false };
        let len = c.cache_len as usize;
        let ob = old_base as usize;
        if c.needs_paint || c.cache_clip != dl.clip() || c.cache_clip_r != dl.clip_radius() || ob + len > self.prev.cmds.len() {
            return false;
        }
        dl.cmds.extend_from_slice(&self.prev.cmds[ob..ob + len]);
        self.reused += len;
        true
    }

    /// Paint kids of `id` with culling (when `clips`) and record their cache spans
    /// relative to `start` (the parent's first command).
    pub fn paint_kids(&mut self, id: WidgetId, dl: &mut DisplayList, old_base: i32, start: usize, clips: bool) {
        let n = self.kid_count(id);
        for i in 0..n {
            let Some(k) = self.kid(id, i) else { continue };
            let at = dl.cmds.len();
            let clip = dl.clip();
            let clip_r = dl.clip_radius();
            let Some(kc) = self.tree.core_mut(k) else { continue };
            let old_cache_ok = kc.cache_ok;
            let mut need_inval = !old_cache_ok;
            if clips && !gfx::overlaps(gfx::inflate(kc.bounds, CULL_MARGIN), clip) {
                if kc.cache_bounds != kc.bounds {
                    need_inval = true;
                }
                kc.cache_bounds = kc.bounds;
                kc.cache_clip = clip;
                kc.cache_clip_r = clip_r;
                kc.culled = true;
            } else {
                let old_child = if old_base >= 0 && old_cache_ok && !kc.culled { old_base + kc.cache_off } else { -1 };
                kc.culled = false;
                self.paint_tree(k, dl, old_child);
            }
            if let Some(kc) = self.tree.core_mut(k) {
                kc.cache_off = (at - start) as i32;
                kc.cache_len = (dl.cmds.len() - at) as i32;
                kc.cache_ok = true;
            }
            if need_inval {
                self.invalidate_anim(k);
            }
        }
    }

    pub(crate) fn paint_click_ring(&mut self, id: WidgetId, dl: &mut DisplayList) {
        if !self.show_focus_ring(id) {
            return;
        }
        let Some(c) = self.core(id) else { return };
        if c.on_click.is_some() {
            crate::widget::paint_focus_ring(dl, c.bounds, 0.0);
        }
    }

    fn mark_paint(&mut self, id: WidgetId) -> bool {
        self.take_requests(id);
        let Some(c) = self.tree.core_mut(id) else { return false };
        let mut need = c.self_needs_paint();
        c.dirty = false;
        let n = self.kid_count(id);
        for i in 0..n {
            if let Some(k) = self.kid(id, i) {
                if self.mark_paint(k) {
                    need = true;
                }
            }
        }
        if let Some(c) = self.tree.core_mut(id) {
            c.needs_paint = need;
        }
        need
    }

    fn paint_root(&mut self, dl: &mut DisplayList, id: WidgetId) {
        let at = dl.cmds.len();
        let (old_base, old_cache_ok) = match self.tree.core(id) {
            Some(c) => (if self.reuse_ok && c.cache_ok { c.cache_off } else { -1 }, c.cache_ok),
            _ => (-1, false),
        };
        self.paint_tree(id, dl, old_base);
        if let Some(c) = self.tree.core_mut(id) {
            c.cache_off = at as i32;
            c.cache_len = (dl.cmds.len() - at) as i32;
            c.cache_ok = true;
        }
        if !old_cache_ok {
            self.invalidate_anim(id);
        }
    }

    // ------------------------------------------------------------------
    // motion / animation

    pub fn set_motion(&mut self, m: Motion) {
        self.motion = m;
    }
    pub fn set_system_reduced_motion(&mut self, on: bool) {
        self.system_reduced = on;
    }
    pub fn reduced_motion(&self) -> bool {
        self.motion == Motion::Reduced || self.motion == Motion::System && self.system_reduced
    }

    /// Go `AnimateTheme`: tween existing colours over 180ms, add new ones at once.
    pub fn animate_theme<'a>(&mut self, tokens: impl IntoIterator<Item = (&'a str, &'a str)>) {
        if self.reduced_motion() {
            self.tween = None;
            theme::apply_theme(tokens);
            self.invalidate_all();
            return;
        }
        let mut tw = ThemeTween { start: self.now(), targets: Vec::new(), from: Vec::new(), to: Vec::new() };
        theme::with_theme(|th| {
            for (k, v) in tokens {
                let c = theme::theme_color(v);
                match th.slot(k) {
                    Some(existing) => {
                        tw.targets.push(k.to_string());
                        tw.from.push(*existing);
                        tw.to.push(c);
                    }
                    None => th.set(k, c),
                }
            }
        });
        if tw.targets.is_empty() {
            self.tween = None;
            return;
        }
        self.tween = Some(tw);
        self.invalidate_all();
    }

    fn advance_tween(&mut self) {
        let Some(tw) = &self.tween else { return };
        let t = (self.now().saturating_duration_since(tw.start).as_secs_f64() / THEME_TWEEN_DUR.as_secs_f64()) as f32;
        if t >= 1.0 {
            theme::with_theme(|th| {
                for (i, k) in tw.targets.iter().enumerate() {
                    th.set(k, tw.to[i]);
                }
            });
            self.tween = None;
            return;
        }
        let e = ease_out(t);
        theme::with_theme(|th| {
            for (i, k) in tw.targets.iter().enumerate() {
                th.set(k, gfx::mix(tw.from[i], tw.to[i], e));
            }
        });
    }

    fn anim_geometry(&mut self, dl: &mut DisplayList) {
        let now = self.now();
        let mut dt = self.frame_at.map(|f| now.saturating_duration_since(f).as_secs_f32()).unwrap_or(0.0);
        if dt <= 0.0 || dt > 0.05 {
            dt = 0.016;
        }
        self.frame_at = Some(now);
        self.animating = false;
        self.sliding = false;
        if self.structural && self.reduced_motion() {
            self.structural = false;
        }
        if let Some(root) = self.root {
            self.anim_walk(root, dt);
        }
        self.structural = false;
        if self.sliding {
            if let Some(root) = self.root {
                self.slide_walk(root, 0.0);
            }
        }
        if self.animating {
            dl.geom_animation = true;
        }
    }

    pub(crate) fn anim_walk(&mut self, id: WidgetId, dt: f32) {
        let structural = self.structural;
        let (in_new, in_no_fade) = (self.in_new, self.in_no_fade);
        let reduced = self.reduced_motion();
        let Some(b) = self.tree.core_mut(id) else { return };
        if !structural && b.anim_clean {
            return;
        }
        let is_new = !b.had_frame;
        if is_new {
            b.had_frame = true;
            if !b.slide_in.is_zero() && !b.slide_out {
                b.slide_r = 1.0;
                b.slide_for = b.slide_in;
            }
            if !b.fade_in.is_zero() && !b.fade_out {
                b.fade_r = 1.0;
                b.fade_for = b.fade_in;
            } else if b.slide_in.is_zero() && structural && !in_new && !in_no_fade && !b.no_fade {
                b.fade_r = 1.0;
            }
        } else if structural && (b.bounds.x != b.prev_x || b.bounds.y != b.prev_y) {
            let k = 1.0 - ease_out(1.0 - b.anim_r);
            b.anim_dx = b.prev_x + b.anim_dx * k - b.bounds.x;
            b.anim_dy = b.prev_y + b.anim_dy * k - b.bounds.y;
            b.anim_r = 1.0;
        }
        b.prev_x = b.bounds.x;
        b.prev_y = b.bounds.y;
        let mut animating = false;
        let mut sliding = false;
        let mut moved_by_anim = false;
        if b.anim_r > 0.0 {
            moved_by_anim = true;
            b.anim_r -= dt / SLIDE_DUR.as_secs_f32();
            if b.anim_r < 0.0 {
                b.anim_r = 0.0;
            }
            let k = 1.0 - ease_out(1.0 - b.anim_r);
            b.bounds.x += b.anim_dx * k;
            b.bounds.y += b.anim_dy * k;
            if b.anim_r > 0.0 {
                animating = true;
            }
        }
        if b.fade_r > 0.0 {
            let dur = if b.fade_for > Duration::ZERO { b.fade_for } else { FADE_DUR };
            b.fade_r -= dt / dur.as_secs_f32();
            if b.fade_r <= 0.0 {
                b.fade_r = 0.0;
                b.fade_for = Duration::ZERO;
                b.dirty = true;
            } else {
                animating = true;
            }
        }
        if b.slide_r > 0.0 {
            let step = if is_new { 0.0 } else { dt / b.slide_for.as_secs_f32() };
            b.slide_r -= step;
            if b.slide_r <= 0.0 || reduced {
                b.slide_r = 0.0;
                b.dirty = true;
            } else {
                animating = true;
                sliding = true;
            }
        }
        let no_fade = b.no_fade;
        let wants_req = b.wants_focus || b.wants_reveal;
        let n_kids = b.kids.len();
        let (mut need, had_dirty);
        if wants_req {
            self.animating |= animating;
            self.sliding |= sliding;
            self.take_requests(id);
            let Some(b) = self.tree.core_mut(id) else { return };
            had_dirty = b.dirty;
            need = b.self_needs_paint();
            b.dirty = false;
        } else {
            had_dirty = b.dirty;
            need = b.self_needs_paint();
            b.dirty = false;
            self.animating |= animating;
            self.sliding |= sliding;
        }
        let mut kids_anim_clean = true;
        if n_kids > 0 {
            self.in_new = in_new || is_new;
            self.in_no_fade = in_no_fade || no_fade;
            for i in 0..n_kids {
                if let Some(k) = self.kid(id, i) {
                    self.anim_walk(k, dt);
                    if let Some(c) = self.tree.core(k) {
                        if c.needs_paint {
                            need = true;
                        }
                        if !c.anim_clean {
                            kids_anim_clean = false;
                        }
                    }
                }
            }
            self.in_new = in_new;
            self.in_no_fade = in_no_fade;
        }
        if let Some(b) = self.tree.core_mut(id) {
            b.needs_paint = need;
            b.anim_clean = kids_anim_clean
                && !animating
                && !sliding
                && !had_dirty
                && !moved_by_anim
                && !wants_req
                && b.anim_r == 0.0
                && b.fade_r == 0.0
                && b.slide_r == 0.0
                && !b.wants_focus
                && !b.wants_reveal
                && !b.dirty;
        }
    }

    fn slide_walk(&mut self, id: WidgetId, mut dy: f32) {
        let Some(b) = self.tree.core_mut(id) else { return };
        dy += b.slide_dy();
        b.bounds.y += dy;
        if dy != 0.0 {
            b.anim_clean = false;
        }
        if b.bounds != b.cache_bounds {
            b.needs_paint = true;
        }
        let n = b.kids.len();
        for i in 0..n {
            if let Some(k) = self.kid(id, i) {
                self.slide_walk(k, dy);
            }
        }
    }

    // ------------------------------------------------------------------
    // frames

    #[inline]
    fn can_fast_reuse(&self, w: f32, h: f32) -> bool {
        if !self.same_as_prev
            || !self.has_prev
            || self.full
            || self.structural
            || self.animating
            || self.tween.is_some()
            || w != self.last_w
            || h != self.last_h
            || self.bar().is_some()
            || self.overlay.is_some()
            || self.banner.is_some()
            || self.tip_shown()
        {
            return false;
        }
        if self.ptr_seen && self.right_glass.is_none() && self.button_down.is_none() && self.active.is_none() {
            return false;
        }
        let Some(root) = self.root else { return false };
        if self.prev_root != Some(root) {
            return false;
        }
        let Some(c) = self.tree.core(root) else { return false };
        c.laid_out
            && !c.layout_dirty
            && c.laid_out_at == gfx::r(0.0, 0.0, w, h)
            && c.anim_clean
            && !c.needs_paint
            && c.cache_ok
            && c.cache_off == 0
            && c.cache_len as usize == self.cur.cmds.len()
            && c.cache_clip == gfx::NO_CLIP
            && c.cache_clip_r == 0.0
    }

    /// Go `BuildFrame`: layout, animate, paint into the Ui-owned frame buffer
    /// and return it. The previous frame stays available via `prev_frame()`.
    pub fn build_frame(&mut self, w: f32, h: f32) -> &DisplayList {
        if self.can_fast_reuse(w, h) {
            std::mem::swap(&mut self.cur, &mut self.prev);
            self.frame_at = Some(self.now());
            self.reuse_ok = true;
            self.layout_all = false;
            self.reused = self.cur.cmds.len();
            return &self.cur;
        }
        std::mem::swap(&mut self.cur, &mut self.prev);
        let had_prev = self.has_prev;
        let mut dl = std::mem::take(&mut self.cur);
        dl.reset();
        if dl.measure.is_none() {
            if let Some(m) = self.measure.clone() {
                dl.measure = Some(Arc::new(move |f: &Font, s: &str| {
                    let r = m(f, s);
                    (r.width, r.ascent, r.descent)
                }));
            }
        }
        self.build_into(&mut dl, w, h, had_prev);
        self.cur = dl;
        self.has_prev = true;
        &self.cur
    }

    /// The last built frame.
    pub fn frame(&self) -> &DisplayList {
        &self.cur
    }
    /// The frame before it (for damage diffing), if any.
    pub fn prev_frame(&self) -> Option<&DisplayList> {
        // prev holds the older frame once two frames have been built.
        if self.has_prev && !self.prev.cmds.is_empty() {
            Some(&self.prev)
        } else {
            None
        }
    }

    fn build_into(&mut self, dl: &mut DisplayList, w: f32, h: f32, had_prev: bool) {
        let tweening = self.tween.is_some();
        self.advance_tween();
        let resized = w != self.last_w || h != self.last_h;
        if resized {
            self.last_w = w;
            self.last_h = h;
            self.overlay = None;
            self.clear_tip();
        }
        self.reuse_ok = had_prev && !(self.full || resized || tweening || self.structural);
        self.layout_all = self.full || resized || self.structural || self.animating;
        self.full = false;
        self.reused = 0;
        if dl.cmds.capacity() < self.prev.cmds.len() {
            let want = self.prev.cmds.len() + self.prev.cmds.len() / 8 + 16;
            dl.cmds.reserve(want - dl.cmds.len());
        }
        self.same_as_prev = false;
        self.prev_root = self.root;
        let Some(root) = self.root else { return };
        let bar_h = if self.bar().is_some() { menubar_h() } else { 0.0 };
        self.set_bounds(root, gfx::r(0.0, bar_h, w, h - bar_h));
        self.layout_subtree(root);
        self.rehover();
        self.anim_geometry(dl);
        self.paint_root(dl, root);
        let mut extra_painted = false;
        if let Some(mb) = self.bar() {
            extra_painted = true;
            self.set_bounds(mb, gfx::r(0.0, 0.0, w, bar_h));
            self.mark_paint(mb);
            self.paint_root(dl, mb);
        }
        if let Some(ov) = self.overlay {
            extra_painted = true;
            self.layout_subtree(ov);
            self.mark_paint(ov);
            self.paint_root(dl, ov);
        }
        if self.tip_shown() {
            extra_painted = true;
            self.paint_tip(dl, w, h);
        }
        if let Some(bn) = self.banner {
            extra_painted = true;
            self.set_bounds(bn, gfx::r(0.0, 0.0, w, h));
            self.layout_subtree(bn);
            self.mark_paint(bn);
            self.paint_root(dl, bn);
        }
        self.same_as_prev = !extra_painted
            && self.reuse_ok
            && self.reused == dl.cmds.len()
            && dl.cmds.len() == self.prev.cmds.len()
            && !dl.geom_animation
            && !self.prev.geom_animation
            && self.tree.core(root).is_some_and(|c| {
                !c.needs_paint
                    && c.cache_ok
                    && c.cache_off == 0
                    && c.cache_len as usize == dl.cmds.len()
                    && c.cache_clip == gfx::NO_CLIP
                    && c.cache_clip_r == 0.0
            });
    }

    pub fn set_root(&mut self, w: WidgetId) {
        self.set_focus(None, false);
        self.clear_selection();
        self.clear_tip();
        self.hovered = None;
        self.active = None;
        self.overlay = None;
        self.root = Some(w);
        self.invalidate_all();
    }

    pub fn open_overlay(&mut self, w: WidgetId) {
        self.overlay = Some(w);
        self.invalidate_all();
    }

    pub fn close_overlay(&mut self) {
        if self.overlay.is_some() {
            self.sound("close");
            self.dismiss_overlay();
        }
    }

    pub fn dismiss_overlay(&mut self) {
        if self.overlay.is_some() {
            self.overlay = None;
            self.invalidate_all();
        }
    }

    // ------------------------------------------------------------------
    // menubar hooks (MenuBar widget itself lives in menubar.rs)

    /// Go `UI.bar()`: the menubar if visible.
    pub fn bar(&self) -> Option<WidgetId> {
        let mb = self.menubar?;
        if self.menu_auto_hide && !self.menubar_shown {
            return None;
        }
        Some(mb)
    }

    pub fn toggle_menubar(&mut self) {
        if self.menubar.is_none() || !self.menu_auto_hide {
            return;
        }
        if self.menubar_shown {
            self.hide_menubar();
            return;
        }
        self.menubar_shown = true;
        self.invalidate_all();
    }

    pub fn hide_menubar(&mut self) {
        let Some(mb) = self.menubar else { return };
        if !self.menu_auto_hide || !self.menubar_shown {
            return;
        }
        self.menubar_shown = false;
        self.with_widget(mb, |w, cx| w.menubar_reset(cx, mb));
        self.invalidate_all();
    }

    // ------------------------------------------------------------------
    // input entry points (Go exported methods; each guarded against panics)

    pub fn pointer_down(&mut self, x: f32, y: f32) {
        if self.input() {
            self.eat_up = true;
            return;
        }
        guard_input("pointer-down", || self.pointer_down_inner(x, y));
    }

    pub fn pointer_move(&mut self, x: f32, y: f32) {
        if self.input() {
            return;
        }
        guard_input("pointer-move", || self.pointer_move_inner(x, y));
    }

    pub fn pointer_up(&mut self, x: f32, y: f32) {
        if self.eat_up {
            self.eat_up = false;
            return;
        }
        if self.input() {
            return;
        }
        guard_input("pointer-up", || self.pointer_up_inner(x, y));
    }

    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32) {
        if self.input() {
            return;
        }
        guard_input("wheel", || self.wheel_inner(x, y, dx, dy));
    }

    pub fn char_input(&mut self, r: char) {
        if self.eat_char {
            self.eat_char = false;
            return;
        }
        if self.input() {
            return;
        }
        guard_input("char", || self.char_input_inner(r));
    }

    pub fn key_down(&mut self, k: &Key) -> bool {
        self.eat_char = false;
        if self.input() {
            self.eat_char = true;
            return true;
        }
        let mut handled = false;
        guard_input("key", || handled = self.key_down_inner(k));
        handled
    }

    pub fn context_click(&mut self, x: f32, y: f32) {
        if self.input() {
            return;
        }
        guard_input("context-click", || crate::contextmenu_hook::context_click(self, x, y));
    }

    pub fn right_down(&mut self, x: f32, y: f32) -> bool {
        if self.input() {
            return true;
        }
        let mut captured = false;
        guard_input("right-down", || {
            if let Some(g) = self.root.and_then(|r| self.glass_at(r, x, y, true)) {
                self.right_glass = Some(g);
                self.with_widget(g, |w, cx| {
                    if let Some(gl) = w.glass() {
                        gl.rpick_at(cx, g, x, y)
                    }
                });
                captured = true;
            }
        });
        captured
    }

    pub fn right_up(&mut self, x: f32, y: f32) {
        guard_input("right-up", || {
            if let Some(g) = self.right_glass.take() {
                self.with_widget(g, |w, cx| {
                    if let Some(gl) = w.glass() {
                        gl.rdrop_at(cx, g, x, y)
                    }
                });
            }
        });
    }

    pub fn aux_down(&mut self, button: i32) {
        if self.input() {
            return;
        }
        self.clear_tip();
        if self.overlay.is_some() {
            self.close_overlay();
            return;
        }
        if let Some(f) = self.on_aux.clone() {
            guard_input("aux-down", || f(self, button));
        }
    }

    pub fn set_sounds(&mut self, tokens: HashMap<String, String>) {
        self.sounds = tokens;
    }

    /// Go `UI.Sound`.
    pub fn sound(&mut self, token: &str) {
        if token.is_empty() {
            return;
        }
        let src = self.sounds.get(token).cloned();
        if src.is_none() && !matches!(token, "press" | "toggle" | "select" | "open" | "close" | "type") {
            warn_once("unknown sound token", token);
        }
        if let (Some(p), Some(src)) = (self.play_sound.as_mut(), src) {
            if !src.is_empty() {
                p(&src);
            }
        }
    }

    /// Go `UI.Button` (extra mouse buttons, e.g. back/forward).
    pub fn button(&mut self, button: i32, down: bool, x: f32, y: f32, k: &Key) -> bool {
        if down && self.input() {
            self.eat_up = true;
            return true;
        }
        if !down && self.eat_up {
            self.eat_up = false;
            return true;
        }
        let mut handled = false;
        guard_input("button", || handled = self.button_inner(button, down, x, y, k));
        handled
    }

    fn button_inner(&mut self, button: i32, down: bool, x: f32, y: f32, k: &Key) -> bool {
        if !down {
            let Some(w) = self.button_down.take() else { return false };
            return self.with_widget(w, |wd, cx| wd.on_button(cx, w, button, false, x, y, k)).flatten().is_some();
        }
        let Some(root) = self.root else { return false };
        if self.overlay.is_some() || self.last_dialog(Some(root)).is_some() {
            return false;
        }
        let Some(hit) = self.hit_test(root, x, y) else { return false };
        let took = self.with_widget(hit, |wd, cx| wd.on_button(cx, hit, button, true, x, y, k)).flatten();
        if took != Some(true) {
            return false;
        }
        self.clear_tip();
        self.button_down = Some(hit);
        if self.focusable(hit) {
            self.set_focus(Some(hit), false);
        }
        true
    }

    fn glass_at(&mut self, id: WidgetId, x: f32, y: f32, right: bool) -> Option<WidgetId> {
        let c = self.core(id)?;
        let b = c.bounds;
        if c.clips && !contains(b, x, y) {
            return None;
        }
        let mut i = self.kid_count(id);
        while i > 0 {
            i -= 1;
            if let Some(k) = self.kid(id, i) {
                if let Some(f) = self.glass_at(k, x, y, right) {
                    return Some(f);
                }
            }
        }
        let ok = self.widget_mut(id).and_then(|w| w.glass()).is_some_and(|g| if right { g.wants_right() } else { g.wants_wheel() });
        (ok && contains(b, x, y)).then_some(id)
    }

    fn pointer_down_inner(&mut self, x: f32, y: f32) {
        self.clear_selection();
        self.clear_tip();
        self.edge_scroll = None;
        if let Some(ov) = self.overlay {
            let hit = self.hit_test(ov, x, y);
            let Some(hit) = hit else {
                self.close_overlay();
                if let Some(b) = self.bar() {
                    if let Some(bar) = self.hit_test(b, x, y) {
                        self.with_widget(bar, |w, cx| w.on_pointer_down(cx, bar, x, y, 1));
                        return;
                    }
                }
                self.hide_menubar();
                return;
            };
            if self.core(hit).is_some_and(|c| c.disabled) {
                return;
            }
            self.active = Some(hit);
            self.with_widget(hit, |w, cx| w.on_pointer_down(cx, hit, x, y, 1));
            return;
        }
        let mut hit = None;
        if let Some(b) = self.bar() {
            hit = self.hit_test(b, x, y);
        }
        if hit.is_none() {
            self.hide_menubar();
        }
        if hit.is_none() {
            if let Some(r) = self.root {
                hit = self.hit_test(r, x, y);
            }
        }
        let now = self.now();
        let d = &mut self.last_down;
        let quick = d.t.is_some_and(|t| now.saturating_duration_since(t) < DOUBLE_CLICK);
        if quick && (x - d.x).hypot(y - d.y) < 6.0 && hit == d.target {
            d.count += 1;
        } else {
            d.count = 1;
        }
        d.t = Some(now);
        d.x = x;
        d.y = y;
        d.target = hit;
        let count = d.count;
        if let Some(h) = hit {
            if self.core(h).is_some_and(|c| c.disabled) {
                self.set_focus(None, false);
                return;
            }
            if self.core(h).is_some_and(|c| !c.pop_menu_items.is_empty()) {
                self.active = None;
                crate::contextmenu_hook::open_pop_menu(self, h);
                return;
            }
        }
        self.active = hit;
        let focus_target = hit.filter(|&h| self.focusable(h));
        self.set_focus(focus_target, false);
        self.click_focus = focus_target.is_some();
        if let Some(h) = hit {
            self.with_widget(h, |w, cx| w.on_pointer_down(cx, h, x, y, count));
        }
    }

    fn pointer_move_inner(&mut self, x: f32, y: f32) {
        self.ptr_x = x;
        self.ptr_y = y;
        self.ptr_seen = true;
        if let Some(g) = self.right_glass {
            self.with_widget(g, |w, cx| {
                if let Some(gl) = w.glass() {
                    gl.rdrag_at(cx, g, x, y)
                }
            });
            return;
        }
        if let Some(b) = self.button_down {
            self.with_widget(b, |w, cx| w.on_pointer_drag(cx, b, x, y));
            return;
        }
        if let Some(a) = self.active {
            self.with_widget(a, |w, cx| w.on_pointer_drag(cx, a, x, y));
            self.drag_x = x;
            self.drag_y = y;
            self.edge_scroll = self.selection_edge_scroll();
            return;
        }
        self.hover_at(x, y);
    }

    pub(crate) fn rehover(&mut self) {
        if self.ptr_seen && self.right_glass.is_none() && self.button_down.is_none() && self.active.is_none() {
            self.hover_at(self.ptr_x, self.ptr_y);
        }
    }

    fn hover_at(&mut self, x: f32, y: f32) {
        let mut hit = None;
        if let Some(ov) = self.overlay {
            hit = self.hit_test(ov, x, y);
        }
        if hit.is_none() {
            if let Some(b) = self.bar() {
                hit = self.hit_test(b, x, y);
            }
        }
        if hit.is_none() {
            if let Some(r) = self.root {
                hit = self.hit_test(r, x, y);
            }
        }
        self.tip_candidate(hit, x, y);
        if hit.is_some_and(|h| self.core(h).is_some_and(|c| c.disabled)) {
            hit = None;
        }
        if hit != self.hovered {
            if let Some(old) = self.hovered {
                self.with_widget(old, |w, cx| w.on_hover_change(cx, old, false));
            }
            self.hovered = hit;
            if let Some(h) = hit {
                self.with_widget(h, |w, cx| w.on_hover_change(cx, h, true));
            }
        }
        if let Some(h) = hit {
            self.with_widget(h, |w, cx| w.on_pointer_hover(cx, h, x, y));
        }
        if self.set_cursor.is_some() {
            let cur = hit.map(|h| self.cursor_of(h)).unwrap_or_default();
            if let Some(sc) = self.set_cursor.as_mut() {
                sc(&cur);
            }
        }
    }

    /// Go `cursorOf`: per-node MouseCursor overrides the widget's cursor.
    pub fn cursor_of(&self, w: WidgetId) -> String {
        match self.core(w).map(|c| c.mouse_cursor.as_str()).unwrap_or("") {
            "" => self.cursor_of_widget(w).to_string(),
            "arrow" => String::new(),
            c => c.to_string(),
        }
    }

    fn pointer_up_inner(&mut self, x: f32, y: f32) {
        self.edge_scroll = None;
        if let Some(w) = self.active {
            self.with_widget(w, |wd, cx| wd.on_pointer_up(cx, w, x, y));
            self.active = None;
            if let Some(c) = self.core(w) {
                if let Some(f) = c.on_click.clone() {
                    if contains(c.bounds, x, y) {
                        f(self);
                    }
                }
            }
        }
    }

    fn wheel_inner(&mut self, x: f32, y: f32, dx: f32, dy: f32) {
        self.clear_tip();
        let mut scope = self.root;
        if let Some(d) = self.last_dialog(self.root) {
            scope = Some(d);
        }
        let Some(scope) = scope else { return };
        if let Some(g) = self.glass_at(scope, x, y, false) {
            self.with_widget(g, |w, cx| {
                if let Some(gl) = w.glass() {
                    gl.wheel_at(cx, g, x, y, dx, dy)
                }
            });
            return;
        }
        let Some(sv) = self.scroll_target_at(scope, x, y) else { return };
        if dy != 0.0 {
            self.scroll_by(sv, dy);
        }
        if dx != 0.0 {
            self.with_widget(sv, |w, cx| w.scroll_by_x(cx, sv, dx));
        }
    }

    /// Trackpad inertia arrives baked into wheel events.
    fn scroll_target_at(&mut self, id: WidgetId, x: f32, y: f32) -> Option<WidgetId> {
        let c = self.core(id)?;
        let b = c.bounds;
        if c.clips && !contains(b, x, y) {
            return None;
        }
        let mut i = self.kid_count(id);
        while i > 0 {
            i -= 1;
            if let Some(k) = self.kid(id, i) {
                if let Some(f) = self.scroll_target_at(k, x, y) {
                    return Some(f);
                }
            }
        }
        let w = self.widget(id)?;
        if w.is_scroll_target() && contains(b, x, y) && (w.scrollable(self, id) || w.scrollable_x(self, id)) {
            return Some(id);
        }
        None
    }

    // ------------------------------------------------------------------
    // tooltips

    fn tip_for(&mut self, hit: WidgetId, x: f32, y: f32) -> String {
        let t = self.with_widget(hit, |w, cx| w.tip_at(cx, hit, x, y)).unwrap_or_default();
        if !t.is_empty() {
            return t;
        }
        self.core(hit).map(|c| c.tip.clone()).unwrap_or_default()
    }

    fn tip_candidate(&mut self, hit: Option<WidgetId>, x: f32, y: f32) {
        let Some(hit) = hit else {
            self.clear_tip();
            return;
        };
        let tip = self.tip_for(hit, x, y);
        if tip.is_empty() {
            self.clear_tip();
            return;
        }
        if self.tip_w == Some(hit) && self.tip_text == tip {
            if !self.tip_shown() {
                self.tip_x = x;
                self.tip_y = y;
            }
            return;
        }
        self.clear_tip();
        self.tip_w = Some(hit);
        self.tip_text = tip;
        self.tip_x = x;
        self.tip_y = y;
        self.tip_at = Some(self.now() + TIP_DELAY);
        self.invalidate_all();
    }

    pub(crate) fn clear_tip(&mut self) {
        if self.tip_w.is_some() {
            let shown = self.tip_shown();
            self.tip_w = None;
            if shown {
                self.invalidate_all();
            }
        }
    }

    pub(crate) fn tip_shown(&self) -> bool {
        self.tip_w.is_some() && self.tip_at.is_some_and(|at| self.now() >= at)
    }

    fn paint_tip(&mut self, dl: &mut DisplayList, vw: f32, vh: f32) {
        if !self.tip_shown() {
            return;
        }
        let f = gfx::new_font(12.0, FontOpts::default());
        let m = self.measure(&f, &self.tip_text);
        const PAD_X: f32 = 8.0;
        const PAD_Y: f32 = 5.0;
        let w = ceil32(m.width) + PAD_X * 2.0;
        let h = ceil32(m.ascent + m.descent) + PAD_Y * 2.0;
        let x = (self.tip_x + 12.0).min(vw - w - 4.0).max(4.0);
        let y = (self.tip_y + 18.0).min(vh - h - 4.0).max(4.0);
        let bx = gfx::r(x, y, w, h);
        let mt = metrics();
        dl.shadow(bx, gfx::with_alpha(gfx::BLACK, 0.35), 10.0, gfx::corner_radius(mt.radius_control), 0.0, 2.0);
        let edge = theme::color(T::EdgeSoft);
        dl.rect(
            bx,
            theme::color(T::PanelAlt),
            RectOpts { radius: gfx::corner_radius(mt.radius_control), border_width: mt.border_width, border_color: Some(edge) },
        );
        dl.text(self.tip_text.as_str(), x + PAD_X, y + PAD_Y, f, theme::color(T::Ink));
    }

    // ------------------------------------------------------------------
    // keyboard

    fn char_input_inner(&mut self, r: char) {
        if self.on_key_combo.is_some()
            && !self.is_text_input(self.focused)
            && !self.raw_focused()
            && self.overlay.is_none()
            && self.last_dialog(self.root).is_none()
        {
            let combo = if r.is_uppercase() {
                format!("shift+{}", r.to_lowercase())
            } else {
                r.to_string()
            };
            if let Some(&id) = self.key_combos.get(&combo) {
                if let Some(f) = self.on_key_combo.clone() {
                    f(self, id);
                }
                return;
            }
        }
        if let Some(f) = self.focused {
            self.with_widget(f, |w, cx| w.on_char(cx, f, r));
        }
    }

    pub fn focus_widget(&mut self, w: WidgetId) {
        self.set_focus(Some(w), false);
    }

    /// Go `TickIn`: how soon the next timer-driven frame is needed (None = idle).
    pub fn tick_in(&self) -> Option<Duration> {
        let mut tick: Option<Duration> = None;
        let mut take = |d: Duration| {
            if tick.is_none_or(|t| d < t) {
                tick = Some(d);
            }
        };
        if let Some(f) = self.focused {
            if let Some(d) = self.widget(f).and_then(|w| w.blink_tick(self, f)) {
                if d > Duration::ZERO {
                    take(d);
                }
            }
        }
        if self.tip_w.is_some() && !self.tip_shown() {
            let until = self.tip_at.map(|a| a.saturating_duration_since(self.now())).unwrap_or_default();
            take(until.max(Duration::from_millis(1)));
        }
        if self.tween.is_some() {
            take(Duration::from_millis(8));
        }
        if self.edge_scroll.is_some() {
            take(EDGE_SCROLL_TICK);
        }
        tick
    }

    /// Go `NoteTick`.
    pub fn note_tick(&mut self) {
        if let Some(f) = self.focused {
            self.with_widget(f, |w, cx| w.note_tick(cx, f));
        }
        self.step_edge_scroll();
    }

    pub fn set_window_active(&mut self, active: bool) {
        if self.window_inactive != active {
            return;
        }
        self.window_inactive = !active;
        if let Some(f) = self.focused {
            self.with_widget(f, |w, cx| w.on_window_active(cx, f, active));
        }
    }

    pub fn window_inactive(&self) -> bool {
        self.window_inactive
    }

    /// Go `FocusedText`.
    pub fn focused_text(&self) -> Option<TextState> {
        let f = self.focused?;
        let t = self.widget(f)?.text_input_ref()?;
        let (s, e) = t.selection();
        Some(TextState {
            value: t.value().to_string(),
            placeholder: t.placeholder().to_string(),
            sel_start: s,
            sel_end: e,
            multiline: t.multiline(),
            bounds: self.bounds(f),
        })
    }

    /// Go `SyncText`.
    pub fn sync_text(&mut self, value: &str, sel_start: usize, sel_end: usize, typed: bool) {
        let Some(f) = self.focused else { return };
        self.with_widget(f, |w, cx| {
            if let Some(t) = w.text_input() {
                t.sync_from_host(cx, f, value, sel_start, sel_end, typed)
            }
        });
    }

    fn nav_text(&self) -> Option<WidgetId> {
        let f = self.focused?;
        self.widget(f)?.text_input_ref()?.nav_text().then_some(f)
    }

    fn raw_focused(&self) -> bool {
        self.focused.is_some_and(|f| self.widget(f).is_some_and(|w| w.raw_keys(self, f))) && self.overlay.is_none()
    }

    fn with_text<R>(&mut self, id: WidgetId, f: impl FnOnce(&mut dyn crate::widget::TextInput, &mut Ui) -> R) -> Option<R> {
        self.with_widget(id, |w, cx| w.text_input().map(|t| f(t, cx))).flatten()
    }

    fn key_down_inner(&mut self, k: &Key) -> bool {
        if k.name == "Escape" && self.menu_auto_hide && self.bar().is_some() {
            self.hide_menubar();
            return true;
        }
        if self.raw_focused() {
            let f = self.focused.unwrap();
            if self.with_widget(f, |w, cx| w.on_key(cx, f, k)).unwrap_or(false) {
                return true;
            }
        }
        if let Some(b) = self.default_button(k) {
            self.with_widget(b, |w, cx| w.activate(cx, b));
            return true;
        }
        if k.name == "Tab" {
            if let Some(f) = self.focused.filter(|&f| self.is_text_input(Some(f))) {
                if !k.meta && !k.ctrl && !k.alt && self.with_text(f, |t, cx| t.on_tab(cx, f, k.shift)).unwrap_or(false) {
                    return true;
                }
            }
            self.move_focus(if k.shift { -1 } else { 1 });
            return true;
        }
        if let Some(f) = self.nav_text() {
            if !k.meta && !k.ctrl && !k.alt && !k.shift {
                let dir = match k.name.as_str() {
                    "Up" => -1,
                    "Down" => 1,
                    _ => 0,
                };
                if dir != 0 && self.with_text(f, |t, cx| t.on_nav(cx, f, dir)).unwrap_or(false) {
                    return true;
                }
            }
            if k.name == "Escape" && self.with_text(f, |t, cx| t.nav_dismiss(cx, f)).unwrap_or(false) {
                return true;
            }
        }
        if let Some(f) = self.focused {
            if self.with_widget(f, |w, cx| w.on_key(cx, f, k)).unwrap_or(false) {
                return true;
            }
        }
        // with the macOS menu bar, AppKit handles these key combinations before they reach the window
        if let Some(mb) = self.menubar {
            if k.meta || k.ctrl || k.alt {
                let combo = combo_string(k);
                if let Some(id) = self.widget(mb).and_then(|w| w.menu_combo(&combo)) {
                    if self.with_widget(mb, |w, cx| w.menu_perform(cx, mb, id)).unwrap_or(false) {
                        return true;
                    }
                }
            }
        }
        let bare = !k.meta && !k.ctrl && !k.alt;
        if self.on_key_combo.is_some()
            && (!bare || !self.is_text_input(self.focused) && self.overlay.is_none() && self.last_dialog(self.root).is_none())
        {
            if let Some(&id) = self.key_combos.get(&combo_string(k)) {
                if let Some(f) = self.on_key_combo.clone() {
                    f(self, id);
                }
                return true;
            }
        }
        if (k.meta || k.ctrl) && k.name == "c" {
            let s = self.selected_text();
            if !s.is_empty() {
                if let Some(wc) = self.write_clipboard.as_mut() {
                    wc(&s);
                    return true;
                }
            }
            return false;
        }
        if k.name == "Escape" {
            if self.overlay.is_some() {
                self.close_overlay();
                return true;
            }
            if let Some(d) = self.last_dialog(self.root) {
                if self.with_widget(d, |w, cx| w.dialog_dismiss(cx, d)).unwrap_or(false) {
                    return true;
                }
            }
            if self.is_text_input(self.focused) {
                self.set_focus(None, false);
                return true;
            }
            self.clear_selection();
            return true;
        }
        false
    }

    fn default_button(&mut self, k: &Key) -> Option<WidgetId> {
        if k.name != "Enter" || k.meta || k.ctrl || k.alt || k.shift || self.overlay.is_some() || self.is_text_input(self.focused) {
            return None;
        }
        if let Some(f) = self.focused {
            if self.widget(f).is_some_and(|w| w.is_button()) && self.focus_ring && !self.core(f).is_some_and(|c| c.disabled) {
                return None;
            }
        }
        let d = self.last_dialog(self.root)?;
        self.find_default(d)
    }

    fn find_default(&self, w: WidgetId) -> Option<WidgetId> {
        if self.widget(w).is_some_and(|wd| wd.is_default_button()) && !self.core(w).is_some_and(|c| c.disabled) {
            return Some(w);
        }
        self.kids(w).iter().find_map(|&k| self.find_default(k))
    }

    /// Go `lastDialog`: the last Dialog in pre-order (topmost modal).
    pub fn last_dialog(&self, w: Option<WidgetId>) -> Option<WidgetId> {
        let w = w?;
        let mut found = self.widget(w).is_some_and(|wd| wd.is_dialog()).then_some(w);
        for &k in self.kids(w) {
            if let Some(d) = self.last_dialog(Some(k)) {
                found = Some(d);
            }
        }
        found
    }

    // ------------------------------------------------------------------
    // focus

    pub fn set_focus(&mut self, w: Option<WidgetId>, via_keyboard: bool) {
        if self.focused == w && self.focus_ring == via_keyboard {
            return;
        }
        let old = self.focused;
        self.focused = w;
        self.focus_ring = via_keyboard;
        self.click_focus = false;
        if old != w {
            if let Some(o) = old {
                self.with_widget(o, |wd, cx| wd.on_focus_change(cx, o, false));
            }
            if let Some(n) = w {
                self.with_widget(n, |wd, cx| wd.on_focus_change(cx, n, true));
            }
        }
        self.invalidate_all();
    }

    pub fn focused(&self) -> Option<WidgetId> {
        self.focused.filter(|&f| self.exists(f))
    }
    pub fn hovered(&self) -> Option<WidgetId> {
        self.hovered
    }
    pub fn active(&self) -> Option<WidgetId> {
        self.active
    }
    pub fn is_focused(&self, w: WidgetId) -> bool {
        self.focused == Some(w)
    }
    pub fn click_focused(&self, w: WidgetId) -> bool {
        self.click_focus && self.focused == Some(w)
    }
    pub fn show_focus_ring(&self, w: WidgetId) -> bool {
        self.focused == Some(w) && self.focus_ring
    }

    pub fn move_focus(&mut self, dir: i32) {
        self.move_focus_from(self.focused, dir);
    }

    pub fn tab_out(&mut self, w: WidgetId, dir: i32) {
        if self.focused == Some(w) {
            self.move_focus_from(Some(w), dir);
        }
    }

    fn collect_focusable(&self, w: WidgetId, out: &mut Vec<WidgetId>) {
        if self.focusable(w) {
            out.push(w);
        }
        for &k in self.kids(w) {
            self.collect_focusable(k, out);
        }
    }

    fn move_focus_from(&mut self, from: Option<WidgetId>, dir: i32) {
        let scope = self.last_dialog(self.root).or(self.root);
        let mut order = Vec::new();
        if let Some(s) = scope {
            self.collect_focusable(s, &mut order);
        }
        if order.is_empty() {
            return;
        }
        let n = order.len() as i32;
        let idx = order.iter().position(|&w| Some(w) == from).map(|i| i as i32).unwrap_or(-1);
        let next = order[(((idx + dir) % n + n) % n) as usize];
        self.set_focus(Some(next), true);
        self.reveal_widget(next);
        self.with_text(next, |t, cx| t.select_all(cx, next));
    }

    /// Go `RevealWidget`: scroll every scrollable ancestor so `w` is visible.
    pub fn reveal_widget(&mut self, w: WidgetId) {
        let mut p = self.parent(w);
        while let Some(pp) = p {
            if self.widget(pp).is_some_and(|wd| wd.is_scroll_target()) && self.scrollable(pp) {
                let v = self.bounds(pp);
                let b = self.bounds(w);
                if b.y < v.y {
                    self.scroll_by(pp, b.y - v.y - 8.0);
                } else if b.y + b.h > v.y + v.h {
                    self.scroll_by(pp, b.y + b.h - (v.y + v.h) + 8.0);
                }
            }
            p = self.parent(pp);
        }
    }

    pub fn window_drag_at(&mut self, x: f32, y: f32) -> bool {
        let Some(root) = self.root else { return false };
        if self.overlay.is_some() {
            return false;
        }
        if self.bar().is_some() && y < menubar_h() {
            return false;
        }
        if self.hit_test(root, x, y).is_some() {
            return false;
        }
        self.drag_mark_at(root, x, y)
    }

    fn drag_mark_at(&self, w: WidgetId, x: f32, y: f32) -> bool {
        let Some(c) = self.core(w) else { return false };
        if c.clips && !contains(c.bounds, x, y) {
            return false;
        }
        if c.window_drag && contains(c.bounds, x, y) {
            return true;
        }
        self.kids(w).iter().rev().any(|&k| self.drag_mark_at(k, x, y))
    }

    // ------------------------------------------------------------------
    // text selection (label / richtext glyph selection)

    pub fn selection(&self) -> Option<TextSelection> {
        self.sel
    }

    pub fn selection_for(&self, w: WidgetId) -> Option<TextSelection> {
        self.sel.filter(|s| s.owner == w)
    }

    pub fn set_selection(&mut self, w: WidgetId, start: i32, end: i32) {
        self.sel = Some(TextSelection { owner: w, start, end });
        self.invalidate_all();
    }

    pub fn move_selection_end(&mut self, w: WidgetId, end: i32) {
        if let Some(s) = self.sel.as_mut() {
            if s.owner == w && s.end != end {
                s.end = end;
                self.invalidate_all();
            }
        }
    }

    fn selection_edge_scroll(&self) -> Option<WidgetId> {
        let sel = self.sel?;
        if Some(sel.owner) != self.active {
            return None;
        }
        let mut w = self.parent(sel.owner);
        while let Some(p) = w {
            if self.widget(p).is_some_and(|wd| wd.is_scroll_view()) && self.scrollable(p) {
                let b = self.bounds(p);
                if self.drag_y < b.y || self.drag_y > b.y + b.h {
                    return Some(p);
                }
                return None;
            }
            w = self.parent(p);
        }
        None
    }

    fn step_edge_scroll(&mut self) {
        let (Some(sv), Some(active)) = (self.edge_scroll, self.active) else { return };
        let b = self.bounds(sv);
        let mut past = self.drag_y - (b.y + b.h);
        if self.drag_y < b.y {
            past = self.drag_y - b.y;
        }
        let mut step = past.abs().max(8.0).min(80.0) / 4.0;
        if past < 0.0 {
            step = -step;
        }
        let before = self.widget(sv).map(|w| w.scroll_y()).unwrap_or(0.0);
        self.scroll_by(sv, step);
        let moved = self.widget(sv).map(|w| w.scroll_y()).unwrap_or(0.0) - before;
        if moved != 0.0 {
            let (dx, dy) = (self.drag_x, self.drag_y + moved);
            self.with_widget(active, |w, cx| w.on_pointer_drag(cx, active, dx, dy));
        }
    }

    pub fn clear_selection(&mut self) {
        if self.sel.is_some() {
            self.sel = None;
            self.invalidate_all();
        }
    }

    pub fn selected_text(&self) -> String {
        let Some(s) = self.sel else { return String::new() };
        self.widget(s.owner).and_then(|w| w.glyph_text(self, s.owner, s.start, s.end)).unwrap_or_default()
    }

    // ------------------------------------------------------------------
    // veils (veil.rs) — input gate

    pub(crate) fn attached(&self, w: WidgetId) -> bool {
        let mut cur = Some(w);
        while let Some(c) = cur {
            if Some(c) == self.root {
                return true;
            }
            cur = self.parent(c);
        }
        false
    }

    /// Go `UI.input`: notify OnInput; dismiss open veils and swallow the event
    /// while any are still fading.
    pub(crate) fn input(&mut self) -> bool {
        if let Some(f) = self.on_input.clone() {
            f(self);
        }
        if self.veils.is_empty() {
            return false;
        }
        let mut veils = std::mem::take(&mut self.veils);
        veils.retain(|&v| self.core(v).is_some_and(|c| !c.faded_out()) && self.attached(v));
        self.veils = veils;
        let n = self.veils.len();
        for i in 0..n {
            let v = self.veils[i];
            if self.core(v).is_some_and(|c| !c.fade_out) {
                crate::veil::dismiss(self, v);
            }
        }
        !self.veils.is_empty()
    }
}

pub fn menubar_h() -> f32 {
    metrics().row_height
}

/// Go `comboString`: "cmd+ctrl+alt+shift+<lowercased name>", " " → "space".
pub fn combo_string(k: &Key) -> String {
    let mut out = String::new();
    if k.meta {
        out.push_str("cmd+");
    }
    if k.ctrl {
        out.push_str("ctrl+");
    }
    if k.alt {
        out.push_str("alt+");
    }
    if k.shift {
        out.push_str("shift+");
    }
    let name = k.name.to_lowercase();
    if name == " " {
        out.push_str("space");
    } else {
        out.push_str(&name);
    }
    out
}
