//! Port of terminal/ui/widget.go: the `Widget` trait, the shared `Core` every
//! widget carries, and the per-node layout/paint/hit-test defaults.
//!
//! Go embeds `Core` in each widget and dispatches through an interface with a
//! `self` back-pointer. Here every node lives in the `Ui` arena (see tree.rs):
//! the arena stores the `Core` and the boxed widget side by side. Trait methods
//! receive `cx: &mut Ui` (or `&Ui` for pure queries) plus the node's own `id`;
//! a widget reaches its own core with `cx.core(id)` / `cx.core_mut(id)`.
//!
//! While a `&mut self` method runs, the widget box is temporarily taken out of
//! its slot, so `cx` is fully usable. Consequence: inside your own methods call
//! `self.method(cx, id, ..)` directly; `cx.<dispatch>(id, ..)` on yourself sees an
//! empty slot and returns the default (no-op / None / false).

use std::any::Any;
use std::rc::Rc;
use std::time::Duration;

use caution_gfx::{self as gfx, Color, Corners, DisplayList, Rect, RectOpts, Uniforms};

use crate::metrics::metrics;
use crate::semantics::Semantic;
use crate::theme::{self, T};
use crate::ui::Ui;

// ---------------------------------------------------------------------------
// ids

/// Stable, generational handle to a node in the `Ui` arena. Copy, cheap to
/// store; a stale id (node removed) resolves to `None` everywhere.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct WidgetId {
    pub(crate) idx: u32,
    pub(crate) gen: u32,
}

impl WidgetId {
    /// Raw slot index (useful as a dense key in side tables; not unique over time).
    pub fn index(self) -> usize {
        self.idx as usize
    }
}

// ---------------------------------------------------------------------------
// layout value types

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub w: f32,
    pub h: f32,
}

impl Size {
    pub const fn new(w: f32, h: f32) -> Self {
        Size { w, h }
    }
}

/// Anchors relative to the parent's content rect (Go `Anchors`, pointer fields → Option).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Anchors {
    pub left: Option<f32>,
    pub right: Option<f32>,
    pub top: Option<f32>,
    pub bottom: Option<f32>,
    pub center_x: Option<f32>,
    pub center_y: Option<f32>,
}

impl Anchors {
    /// All four edges at `inset` (fill the parent).
    pub fn fill(inset: f32) -> Self {
        Anchors { left: Some(inset), right: Some(inset), top: Some(inset), bottom: Some(inset), ..Default::default() }
    }
}

/// Dock side: "top" | "bottom" | "left" | "right" | "" (fill).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DockSide {
    #[default]
    Fill,
    Top,
    Bottom,
    Left,
    Right,
}

impl DockSide {
    pub fn parse(s: &str) -> Self {
        match s {
            "top" => DockSide::Top,
            "bottom" => DockSide::Bottom,
            "left" => DockSide::Left,
            "right" => DockSide::Right,
            _ => DockSide::Fill,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SizeKind {
    #[default]
    Content,
    Fixed,
    Fill,
}

impl SizeKind {
    pub fn parse(s: &str) -> Self {
        match s {
            "fixed" => SizeKind::Fixed,
            "fill" => SizeKind::Fill,
            _ => SizeKind::Content,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StackSize {
    pub kind: SizeKind,
    pub px: f32,
    pub weight: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Effect {
    pub frag: std::sync::Arc<str>,
    pub uniforms: Uniforms,
    pub animate: bool,
}

impl Effect {
    pub fn uniform(&self, name: &str) -> f32 {
        self.uniforms.iter().find(|(k, _)| &**k == name).map(|(_, v)| *v).unwrap_or(0.0)
    }
}

/// Keyboard event (Go `Key`). `name` is the DOM-style key name ("Enter", "a", " ", "Up"…).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Key {
    pub name: String,
    pub meta: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub text: String,
}

impl Key {
    pub fn named(name: &str) -> Self {
        Key { name: name.to_string(), ..Default::default() }
    }
}

/// Context / pop-menu item (Go `ContextItem`, contextmenu.go; defined here
/// because `Core` carries menus).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContextItem {
    pub id: i32,
    pub title: String,
    pub sep: bool,
    pub checked: bool,
    pub disabled: bool,
}

// ---------------------------------------------------------------------------
// callbacks

/// Event callbacks. They get `&mut Ui` so they can mutate the tree; they are
/// cloned out of the core before being called, so re-entrancy is safe.
pub type Callback = Rc<dyn Fn(&mut Ui)>;
pub type IdCallback = Rc<dyn Fn(&mut Ui, i32)>;
pub type SelectionCallback = Rc<dyn Fn(&mut Ui, i32, i32, i32)>;

pub fn contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

pub(crate) const CULL_MARGIN: f32 = 64.0;
pub(crate) const FADE_FRAG: &str = "vec4 effect(vec2 uv) { return src(uv) * u_fade; }";

pub(crate) fn ease_out(t: f32) -> f32 {
    t * (2.0 - t)
}

// ---------------------------------------------------------------------------
// Core

/// State shared by every widget (Go `Core`). Public fields are the inflate /
/// SDK-settable properties; the rest is retained-mode bookkeeping.
#[derive(Default)]
pub struct Core {
    pub parent: Option<WidgetId>,
    pub kids: Vec<WidgetId>,

    pub frame: Option<Rect>,
    pub anchors: Option<Anchors>,
    pub dock: DockSide,
    pub stack_size: StackSize,
    pub grid_span: i32,
    pub width: Option<f32>,
    pub height: Option<f32>,

    pub clips: bool,
    pub no_fade: bool,
    pub fade_in: Duration,
    pub(crate) fade_for: Duration,
    pub(crate) fade_out: bool,
    pub slide_in: Duration,
    pub(crate) slide_for: Duration,
    pub(crate) slide_out: bool,
    pub(crate) slide_r: f32,

    pub(crate) prev_x: f32,
    pub(crate) prev_y: f32,
    pub(crate) had_frame: bool,
    pub(crate) anim_dx: f32,
    pub(crate) anim_dy: f32,
    pub(crate) anim_r: f32,
    pub(crate) fade_r: f32,
    pub effect: Option<Effect>,
    pub window_drag: bool,
    pub tip: String,
    pub mouse_cursor: String,
    pub sound_token: String,
    pub context_items: Vec<ContextItem>,
    pub on_context_pick: Option<IdCallback>,
    pub pop_menu_items: Vec<ContextItem>,
    pub on_pop_menu_pick: Option<IdCallback>,
    pub selection_items: Vec<ContextItem>,
    pub on_selection_pick: Option<SelectionCallback>,
    pub on_click: Option<Callback>,
    pub disabled: bool,

    /// Laid-out rect in window coordinates (set by the parent's layout).
    pub bounds: Rect,

    pub(crate) dirty: bool,
    pub(crate) needs_paint: bool,
    pub(crate) cache_off: i32,
    pub(crate) cache_len: i32,
    pub(crate) cache_ok: bool,
    pub(crate) cache_bounds: Rect,
    pub(crate) cache_clip: Rect,
    pub(crate) cache_clip_r: f32,

    pub(crate) layout_dirty: bool,
    pub(crate) laid_out: bool,
    pub(crate) laid_out_at: Rect,

    pub(crate) wants_focus: bool,
    pub(crate) wants_reveal: bool,
    pub(crate) culled: bool,
    /// True when this entire subtree is steady for `anim_walk` (all nodes have
    /// `had_frame`, no active animations/dirty/requests, `prev_x/y == bounds`,
    /// and `needs_paint` already matches `self_needs_paint() || kids`).
    pub(crate) anim_clean: bool,

    pub(crate) sem_id: i32,
}

impl Core {
    pub fn faded_out(&self) -> bool {
        self.fade_out && self.fade_r == 0.0
    }
    pub fn slid_out(&self) -> bool {
        self.slide_out && self.slide_r == 0.0
    }
    pub fn fading_out(&self) -> bool {
        self.fade_out
    }
    pub fn sliding_out(&self) -> bool {
        self.slide_out
    }
    pub(crate) fn self_needs_paint(&self) -> bool {
        self.dirty
            || !self.cache_ok
            || self.bounds != self.cache_bounds
            || self.anim_r > 0.0
            || self.fade_r > 0.0
            || self.slide_r > 0.0
    }
    pub(crate) fn slide_dy(&self) -> f32 {
        if self.slide_r <= 0.0 {
            return 0.0;
        }
        let t = 1.0 - self.slide_r;
        if self.slide_out {
            return self.bounds.h * t * t;
        }
        self.bounds.h * (1.0 - ease_out(t))
    }
    /// Go `Core.IntrinsicSize`: explicit Width/Height or zero.
    pub fn explicit_size(&self) -> Size {
        Size { w: self.width.unwrap_or(0.0), h: self.height.unwrap_or(0.0) }
    }
    /// Go's HitTest "has something to show/do" tail condition (minus Interactive()).
    pub(crate) fn hit_worthy(&self) -> bool {
        self.on_click.is_some()
            || !self.tip.is_empty()
            || !self.context_items.is_empty()
            || !self.pop_menu_items.is_empty()
            || !self.selection_items.is_empty()
    }
}

// ---------------------------------------------------------------------------
// capability traits (replace Go type assertions on concrete widget types)

/// Implemented by TextField and TextArea (Go: `u.focused.(*TextField)` /
/// `(*TextArea)` switches in ui.go). Returned from `Widget::text_input`.
pub trait TextInput {
    fn value(&self) -> &str;
    fn placeholder(&self) -> &str;
    /// Character (rune) indices (Go selStart/selEnd, matching FocusedText / SyncText).
    fn selection(&self) -> (usize, usize);
    fn multiline(&self) -> bool;
    /// Sync text and selection (character/rune indices) from the host IME/input bridge.
    fn sync_from_host(&mut self, cx: &mut Ui, id: WidgetId, value: &str, sel_start: usize, sel_end: usize, typed: bool);
    fn select_all(&mut self, cx: &mut Ui, id: WidgetId);
    fn force_clear(&mut self, cx: &mut Ui, id: WidgetId);
    /// Tab with an OnTab handler: call it and return true; else false.
    fn on_tab(&mut self, cx: &mut Ui, id: WidgetId, shift: bool) -> bool;
    /// Go `navText()`: TextField always, TextArea only with NavKeys.
    fn nav_text(&self) -> bool;
    /// Up/Down with an OnNav handler: call it (dir -1/1) and return true.
    fn on_nav(&mut self, cx: &mut Ui, id: WidgetId, dir: i32) -> bool;
    /// Escape when NavKeys && OnDismiss: call it and return true.
    fn nav_dismiss(&mut self, cx: &mut Ui, id: WidgetId) -> bool;
}

/// Implemented by Glass (glass.go). Returned from `Widget::glass`.
pub trait GlassInput {
    fn wants_right(&self) -> bool; // OnRPick != nil
    fn wants_wheel(&self) -> bool; // OnWheelAt != nil
    fn rpick_at(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32);
    fn rdrag_at(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32);
    fn rdrop_at(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32);
    fn wheel_at(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32, dx: f32, dy: f32);
}

// ---------------------------------------------------------------------------
// the Widget trait

/// `AsAny` lets `Ui::downcast{_mut}` reach concrete types (Go type assertions).
pub trait AsAny: Any {
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}
impl<T: Any> AsAny for T {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Go `Widget` interface. Every method has the Go `Core` default.
#[allow(unused_variables)]
pub trait Widget: AsAny {
    // ---- layout ----
    /// Natural size. Default: explicit Width/Height or 0 (Go Core.IntrinsicSize).
    fn intrinsic_size(&mut self, cx: &mut Ui, id: WidgetId) -> Size {
        cx.core(id).map(|c| c.explicit_size()).unwrap_or_default()
    }
    /// Height for a given width, if the widget wraps (Go HeightForWidth).
    fn height_for_width(&mut self, cx: &mut Ui, id: WidgetId, w: f32) -> Option<f32> {
        None
    }
    /// Go `MinContentWidth()` capability (Label/RichText: widest unbreakable
    /// word). Grid content columns shrink to it. None = not supported.
    fn min_content_width(&mut self, cx: &mut Ui, id: WidgetId) -> Option<f32> {
        None
    }
    /// Place kids inside `cx.core(id).bounds`, then `cx.layout_subtree(kid)` each.
    /// Default: anchors/frame layout into own bounds (Go Core.LayoutChildren).
    fn layout_children(&mut self, cx: &mut Ui, id: WidgetId) {
        let b = cx.bounds(id);
        cx.layout_into(id, b);
    }

    // ---- paint ----
    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {}
    fn paint_overlay(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {}
    /// Paint self + kids with retained-command reuse. Override only to change
    /// traversal (rare); call `crate::widget::paint_tree_default` for the rest.
    fn paint_tree(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList, old_base: i32) {
        paint_tree_default(self, cx, id, dl, old_base)
    }
    /// Corner radius for the kid clip when `core.clips` (Go clipRadius()).
    fn clip_radius(&self, cx: &Ui, id: WidgetId) -> f32 {
        0.0
    }

    // ---- interaction queries ----
    fn interactive(&self, cx: &Ui, id: WidgetId) -> bool {
        false
    }
    fn focusable(&self, cx: &Ui, id: WidgetId) -> bool {
        cx.core(id).is_some_and(|c| c.on_click.is_some())
    }
    fn cursor(&self, cx: &Ui, id: WidgetId) -> &'static str {
        ""
    }
    fn semantics(&self, cx: &Ui, id: WidgetId) -> Option<Semantic> {
        let c = cx.core(id)?;
        c.on_click.as_ref()?;
        Some(Semantic { role: crate::semantics::Role::Button, label: c.tip.clone(), ..Default::default() })
    }
    /// Deepest widget at (x,y), or None. Default: Go Core.HitTest.
    fn hit_test(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) -> Option<WidgetId> {
        hit_test_default(self, cx, id, x, y)
    }
    /// Go PointTipper.TipAt: point-specific tooltip; "" falls back to core.tip.
    fn tip_at(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) -> String {
        String::new()
    }

    // ---- events ----
    /// Default: Space/Enter activates a clickable core (Go Core.OnKey).
    fn on_key(&mut self, cx: &mut Ui, id: WidgetId, k: &Key) -> bool {
        let Some(c) = cx.core(id) else { return false };
        if c.on_click.is_none() || !is_press_key(k) || cx.click_focused(id) {
            return false;
        }
        self.activate(cx, id);
        true
    }
    fn on_char(&mut self, cx: &mut Ui, id: WidgetId, r: char) -> bool {
        false
    }
    fn on_focus_change(&mut self, cx: &mut Ui, id: WidgetId, focused: bool) {}
    /// Default: run core.on_click.
    fn activate(&mut self, cx: &mut Ui, id: WidgetId) {
        if let Some(f) = cx.core(id).and_then(|c| c.on_click.clone()) {
            f(cx);
        }
    }
    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32, detail: i32) {}
    fn on_pointer_drag(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {}
    fn on_pointer_up(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {}
    fn on_hover_change(&mut self, cx: &mut Ui, id: WidgetId, hovered: bool) {}
    fn on_pointer_hover(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {}
    /// Go buttonTaker.OnButton (extra mouse buttons). Return true to capture.
    fn on_button(&mut self, cx: &mut Ui, id: WidgetId, button: i32, down: bool, x: f32, y: f32, k: &Key) -> Option<bool> {
        None
    }
    /// Go rawKeyer.RawKeys: focused widget gets keys before any UI shortcut.
    fn raw_keys(&self, cx: &Ui, id: WidgetId) -> bool {
        false
    }

    // ---- scrolling (Go ScrollTarget / HScrollTarget) ----
    fn is_scroll_target(&self) -> bool {
        false
    }
    fn scrollable(&self, cx: &Ui, id: WidgetId) -> bool {
        false
    }
    fn scrollable_x(&self, cx: &Ui, id: WidgetId) -> bool {
        false
    }
    fn scroll_by(&mut self, cx: &mut Ui, id: WidgetId, dy: f32) {}
    fn scroll_by_x(&mut self, cx: &mut Ui, id: WidgetId, dx: f32) {}
    /// Current vertical offset (ScrollView edge-scroll uses it).
    fn scroll_y(&self) -> f32 {
        0.0
    }

    // ---- timers / animation ticks ----
    /// Go TickIn contribution while this widget is focused (caret blink etc.).
    fn blink_tick(&self, cx: &Ui, id: WidgetId) -> Option<Duration> {
        None
    }
    /// Go NoteTick contribution while focused (e.g. mark dirty for caret blink).
    fn note_tick(&mut self, cx: &mut Ui, id: WidgetId) {}
    /// Window became (in)active while this widget is focused.
    fn on_window_active(&mut self, cx: &mut Ui, id: WidgetId, active: bool) {}

    // ---- text selection owner (Go selectionOwner) ----
    fn glyph_text(&self, cx: &Ui, id: WidgetId, start: i32, end: i32) -> Option<String> {
        None
    }

    // ---- capabilities replacing concrete-type switches ----
    fn text_input(&mut self) -> Option<&mut dyn TextInput> {
        None
    }
    fn text_input_ref(&self) -> Option<&dyn TextInput> {
        None
    }
    fn glass(&mut self) -> Option<&mut dyn GlassInput> {
        None
    }
    fn is_dialog(&self) -> bool {
        false
    }
    /// Dialog: Escape dismiss (sound "close" + OnDismiss). Return false if no handler.
    fn dialog_dismiss(&mut self, cx: &mut Ui, id: WidgetId) -> bool {
        false
    }
    fn is_button(&self) -> bool {
        false
    }
    /// Button.Default (dialog Enter target).
    fn is_default_button(&self) -> bool {
        false
    }
    fn is_scroll_view(&self) -> bool {
        false
    }
    fn is_veil(&self) -> bool {
        false
    }
    /// MenuBar (menubar.rs): Go HideMenubar's widget part — dismiss own popover
    /// if it is `cx.overlay`, reset open/hover indices.
    fn menubar_reset(&mut self, cx: &mut Ui, id: WidgetId) {}
    /// MenuBar: Go `Combos()[combo]` — item id bound to a canonical combo string.
    fn menu_combo(&self, combo: &str) -> Option<i32> {
        None
    }
    /// MenuBar: Go `Perform(id)`.
    fn menu_perform(&mut self, cx: &mut Ui, id: WidgetId, item: i32) -> bool {
        false
    }
    /// Optimization hint: false if `intrinsic_size` is the default `explicit_size`.
    fn has_custom_intrinsic_size(&self) -> bool {
        true
    }
    /// Optimization hint: false if `height_for_width` always returns `None`.
    fn may_wrap(&self) -> bool {
        true
    }
    /// Optimization hint: false if `layout_children` is the default `layout_into(bounds)`.
    fn has_custom_layout(&self) -> bool {
        true
    }
    /// Optimization hint: false if `paint_overlay` is a no-op.
    fn has_paint_overlay(&self) -> bool {
        true
    }

    /// TableView: semantics Activate(row) selects a row. Return true if handled.
    fn activate_row(&mut self, cx: &mut Ui, id: WidgetId, row: i32) -> bool {
        false
    }
}

pub(crate) fn is_press_key(k: &Key) -> bool {
    (k.name == " " || k.name == "Enter") && !k.meta && !k.ctrl && !k.alt
}

/// Plain container: a `Core` with no behaviour of its own (Go `&Core{}` uses).
#[derive(Default)]
pub struct Plain;
impl Widget for Plain {
    fn has_custom_intrinsic_size(&self) -> bool {
        false
    }
    fn may_wrap(&self) -> bool {
        false
    }
    fn has_custom_layout(&self) -> bool {
        false
    }
    fn has_paint_overlay(&self) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// default traversals (Go Core.PaintTree / Core.HitTest)

/// Go `Core.HitTest`.
pub fn hit_test_default<W: Widget + ?Sized>(w: &mut W, cx: &mut Ui, id: WidgetId, x: f32, y: f32) -> Option<WidgetId> {
    let c = cx.core(id)?;
    if c.slide_out {
        return None;
    }
    let inside = contains(c.bounds, x, y);
    if c.clips && !inside {
        return None;
    }
    if let Some(hit) = cx.hit_test_kids(id, x, y) {
        return Some(hit);
    }
    let c = cx.core(id)?;
    if inside && (w.interactive(cx, id) || c.hit_worthy()) {
        return Some(id);
    }
    None
}

/// Go `Core.PaintTree`: reuse the previous frame's commands for clean subtrees,
/// cull clipped-out kids, wrap fades/effects/disabled in layers.
pub fn paint_tree_default<W: Widget + ?Sized>(w: &mut W, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList, old_base: i32) {
    if cx.try_reuse(id, dl, old_base) {
        return;
    }
    let start = dl.cmds.len();
    let (bounds, clips, disabled, fade_r, fade_out, has_kids, fx, need_inval) = {
        let clip = dl.clip();
        let clip_r = dl.clip_radius();
        let Some(c) = cx.tree.core_mut(id) else { return };
        let need_inval = c.cache_bounds != c.bounds || !c.cache_ok;
        c.cache_bounds = c.bounds;
        c.cache_clip = clip;
        c.cache_clip_r = clip_r;
        if c.faded_out() || c.slid_out() {
            if need_inval {
                cx.invalidate_anim(id);
            }
            return;
        }
        let fx = match &c.effect {
            Some(e) if !e.frag.is_empty() => Some(e.clone()),
            _ => None,
        };
        (c.bounds, c.clips, c.disabled, c.fade_r, c.fade_out, !c.kids.is_empty(), fx, need_inval)
    };
    if need_inval {
        cx.invalidate_anim(id);
    }
    let fading = fade_r > 0.0;
    if fading {
        dl.begin_layer(gfx::inflate(bounds, 24.0));
    }
    if fx.is_some() {
        dl.begin_layer(bounds);
    }
    if disabled {
        dl.begin_layer(gfx::inflate(bounds, 4.0));
    }
    w.paint_self(cx, id, dl);
    if cx.focus_ring && cx.focused == Some(id) {
        cx.paint_click_ring(id, dl);
    }
    if clips {
        let rad = w.clip_radius(cx, id);
        dl.push_round_clip(bounds, rad);
    }
    if has_kids {
        cx.paint_kids(id, dl, old_base, start, clips);
    }
    if w.has_paint_overlay() {
        w.paint_overlay(cx, id, dl);
    }
    if clips {
        dl.pop_clip();
    }
    if disabled {
        dl.end_layer(FADE_FRAG, uniforms1("u_fade", 0.45), false);
    }
    if let Some(fx) = fx {
        let fps = fx.uniform(caution_wire_ufps());
        dl.end_layer_at(fx.frag.clone(), fx.uniforms.clone(), fx.animate, fps);
    }
    if fading {
        let t = if fade_out { fade_r } else { 1.0 - fade_r };
        dl.end_layer(FADE_FRAG, uniforms1("u_fade", ease_out(t)), false);
    }
}

#[inline]
fn caution_wire_ufps() -> &'static str {
    caution_wire::U_FPS
}

pub fn uniforms1(name: &str, v: f32) -> Uniforms {
    let mut u = Uniforms::new();
    u.push((name.into(), v));
    u
}

/// Go `PaintFocusRing` (widgets.go; lives in core because Core paints the click ring).
pub fn paint_focus_ring(dl: &mut DisplayList, around: Rect, radius: f32) {
    let w = metrics().focus_ring;
    let off = w + 1.0;
    let ring = gfx::with_alpha(theme::color(T::Accent), 0.8);
    dl.rect(
        gfx::inflate(around, off),
        Color::default(),
        RectOpts { radius: corners(radius + off), border_width: w, border_color: Some(ring) },
    );
}

pub fn corners(r: f32) -> Corners {
    gfx::corner_radius(r)
}
