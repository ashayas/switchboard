//! Port of terminal/ui/glass.go: a transparent input layer over a subtree that
//! reports picks (with the id of the node under the pointer), drags, drops,
//! right-button gestures and coalesced wheel deltas back to the server, and can
//! tint itself on hover.

use std::rc::Rc;
use std::time::{Duration, Instant};

use caution_gfx::{Color, DisplayList};

use crate::semantics::{Role, Semantic};
use crate::widget::{is_press_key, GlassInput};
use crate::{contains, paint_focus_ring, Key, Ui, Widget, WidgetId};

/// Go `dragCoalesce`: at most one drag/wheel report per 33ms.
pub(crate) const DRAG_COALESCE: Duration = Duration::from_millis(33);

pub type PointFn = Rc<dyn Fn(&mut Ui, f32, f32)>;

#[derive(Default)]
pub struct Glass {
    /// (x, y relative to the glass, wire id of the deepest node under the pointer or 0)
    pub on_pick: Option<Rc<dyn Fn(&mut Ui, f32, f32, i32)>>,
    pub on_drag_to: Option<PointFn>,
    pub on_drop_at: Option<PointFn>,
    /// (x, y, accumulated dx, accumulated dy)
    pub on_wheel_at: Option<Rc<dyn Fn(&mut Ui, f32, f32, f32, f32)>>,
    pub on_r_pick: Option<PointFn>,
    pub on_r_drag_to: Option<PointFn>,
    pub on_r_drop_at: Option<PointFn>,
    /// Maps a node to its wire id (0 = not a wire node); proto installs it.
    pub id_of: Option<Rc<dyn Fn(&Ui, WidgetId) -> i32>>,
    pub hover_fill: Option<Color>,
    hovered: bool,

    dragging: bool,
    last_sent: Option<Instant>,
    wheel_dx: f32,
    wheel_dy: f32,
    wheel_sent: Option<Instant>,
    pub(crate) r_sent: Option<Instant>,
}

/// Go `time.Since(t) < d` with a zero `t` (never sent) being false.
fn within(now: Instant, t: Option<Instant>, d: Duration) -> bool {
    t.is_some_and(|t| now.saturating_duration_since(t) < d)
}

impl Glass {
    pub fn new() -> Self {
        Self::default()
    }

    /// Go `targetAt`: wire id of the deepest node under (x, y) in the whole tree, skipping this glass.
    fn target_at(&self, cx: &Ui, id: WidgetId, x: f32, y: f32) -> i32 {
        let Some(id_of) = &self.id_of else { return 0 };
        let mut root = id;
        while let Some(p) = cx.parent(root) {
            root = p;
        }
        let mut w = deepest_at(cx, id, root, x, y);
        while let Some(n) = w {
            let v = id_of(cx, n);
            if v != 0 {
                return v;
            }
            w = cx.parent(n);
        }
        0
    }
}

/// Go `deepestAt`: containment only (interactivity is irrelevant), clipped parents prune.
fn deepest_at(cx: &Ui, glass: WidgetId, w: WidgetId, x: f32, y: f32) -> Option<WidgetId> {
    if w == glass {
        return None;
    }
    let c = cx.core(w)?;
    let inside = contains(c.bounds, x, y);
    if c.clips && !inside {
        return None;
    }
    for &k in cx.kids(w).iter().rev() {
        if let Some(hit) = deepest_at(cx, glass, k, x, y) {
            return Some(hit);
        }
    }
    inside.then_some(w)
}

impl Widget for Glass {
    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        self.on_pick.is_some()
    }

    fn focusable(&self, cx: &Ui, id: WidgetId) -> bool {
        self.on_pick.is_some() || cx.core(id).is_some_and(|c| c.on_click.is_some())
    }

    fn on_key(&mut self, cx: &mut Ui, id: WidgetId, k: &Key) -> bool {
        if !self.focusable(cx, id) || !is_press_key(k) || cx.click_focused(id) {
            return false;
        }
        self.activate(cx, id);
        true
    }

    fn activate(&mut self, cx: &mut Ui, id: WidgetId) {
        let b = cx.bounds(id);
        if let Some(f) = self.on_pick.clone() {
            let t = self.target_at(cx, id, b.x + b.w / 2.0, b.y + b.h / 2.0);
            f(cx, b.w / 2.0, b.h / 2.0, t);
        }
        if let Some(f) = cx.core(id).and_then(|c| c.on_click.clone()) {
            f(cx);
        }
    }

    fn semantics(&self, cx: &Ui, id: WidgetId) -> Option<Semantic> {
        if !self.focusable(cx, id) {
            return None;
        }
        Some(Semantic { role: Role::Button, label: cx.core(id)?.tip.clone(), ..Default::default() })
    }

    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32, _detail: i32) {
        let Some(f) = self.on_pick.clone() else { return };
        let b = cx.bounds(id);
        let t = self.target_at(cx, id, x, y);
        f(cx, x - b.x, y - b.y, t);
        self.dragging = self.on_drag_to.is_some() || self.on_drop_at.is_some();
        self.last_sent = Some(cx.now());
    }

    fn on_pointer_drag(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        let Some(f) = self.on_drag_to.clone().filter(|_| self.dragging) else { return };
        let now = cx.now();
        if within(now, self.last_sent, DRAG_COALESCE) {
            return;
        }
        self.last_sent = Some(now);
        let b = cx.bounds(id);
        f(cx, x - b.x, y - b.y);
    }

    fn on_pointer_up(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        if !self.dragging {
            return;
        }
        self.dragging = false;
        if let Some(f) = self.on_drop_at.clone() {
            let b = cx.bounds(id);
            f(cx, x - b.x, y - b.y);
        }
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let b = cx.bounds(id);
        if let Some(fill) = self.hover_fill.filter(|_| self.hovered) {
            dl.fill(b, fill, Default::default());
        }
        // core paints the ring when OnClick is set
        let has_click = cx.core(id).is_some_and(|c| c.on_click.is_some());
        if self.on_pick.is_some() && !has_click && cx.show_focus_ring(id) {
            paint_focus_ring(dl, b, 0.0);
        }
    }

    fn on_hover_change(&mut self, cx: &mut Ui, id: WidgetId, h: bool) {
        if self.hover_fill.is_some() && self.hovered != h {
            self.hovered = h;
            cx.invalidate_widget(id);
        }
    }

    fn glass(&mut self) -> Option<&mut dyn GlassInput> {
        Some(self)
    }
}

impl GlassInput for Glass {
    fn wants_right(&self) -> bool {
        self.on_r_pick.is_some()
    }

    fn wants_wheel(&self) -> bool {
        self.on_wheel_at.is_some()
    }

    fn rpick_at(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        if let Some(f) = self.on_r_pick.clone() {
            let b = cx.bounds(id);
            f(cx, x - b.x, y - b.y);
        }
        self.r_sent = Some(cx.now());
    }

    fn rdrag_at(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        let Some(f) = self.on_r_drag_to.clone() else { return };
        let now = cx.now();
        if within(now, self.r_sent, DRAG_COALESCE) {
            return;
        }
        self.r_sent = Some(now);
        let b = cx.bounds(id);
        f(cx, x - b.x, y - b.y);
    }

    fn rdrop_at(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        if let Some(f) = self.on_r_drop_at.clone() {
            let b = cx.bounds(id);
            f(cx, x - b.x, y - b.y);
        }
    }

    fn wheel_at(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32, dx: f32, dy: f32) {
        let Some(f) = self.on_wheel_at.clone() else { return };
        self.wheel_dx += dx;
        self.wheel_dy += dy;
        let now = cx.now();
        if within(now, self.wheel_sent, DRAG_COALESCE) {
            return;
        }
        self.wheel_sent = Some(now);
        let b = cx.bounds(id);
        let (wdx, wdy) = (self.wheel_dx, self.wheel_dy);
        self.wheel_dx = 0.0;
        self.wheel_dy = 0.0;
        f(cx, x - b.x, y - b.y, wdx, wdy);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::fake_ui;
    use crate::widgets::{Label, Panel};
    use caution_gfx::{FontOpts, Rect};
    use std::cell::RefCell;
    use std::collections::HashMap;

    struct Fixture {
        root: WidgetId,
        g: WidgetId,
        ids: Rc<RefCell<HashMap<WidgetId, i32>>>,
    }

    fn label(u: &mut Ui, text: &str, r: Rect) -> WidgetId {
        let l = u.create(Label::new(text, caution_gfx::Font::new(13.0, FontOpts::default()), None));
        u.set_bounds(l, r);
        l
    }

    fn panel(u: &mut Ui, r: Rect) -> WidgetId {
        let p = u.create(Panel::new());
        u.set_bounds(p, r);
        p
    }

    /// Go `glassFixture`.
    fn fixture(u: &mut Ui) -> Fixture {
        let root = panel(u, Rect::new(0.0, 0.0, 400.0, 300.0));
        let panel_a = panel(u, Rect::new(20.0, 20.0, 100.0, 80.0));
        let label_b = label(u, "b", Rect::new(50.0, 50.0, 60.0, 20.0));
        u.add(panel_a, label_b);
        let panel_c = panel(u, Rect::new(200.0, 20.0, 100.0, 80.0));
        u.core_mut(panel_c).unwrap().clips = true;
        let label_d = label(u, "d", Rect::new(210.0, 30.0, 60.0, 20.0));
        u.add(panel_c, label_d);
        let g = u.create(Glass::new());
        u.set_bounds(g, Rect::new(0.0, 0.0, 400.0, 300.0));
        u.add(root, panel_a);
        u.add(root, panel_c);
        u.add(root, g);
        let ids = Rc::new(RefCell::new(HashMap::from([(root, 1), (panel_a, 2), (label_b, 3), (panel_c, 4), (label_d, 5)])));
        let lookup = ids.clone();
        u.downcast_mut::<Glass>(g).unwrap().id_of = Some(Rc::new(move |_, w| lookup.borrow().get(&w).copied().unwrap_or(0)));
        Fixture { root, g, ids }
    }

    type Picks = Rc<RefCell<Vec<(f32, f32, i32)>>>;

    fn record_picks(u: &mut Ui, g: WidgetId) -> Picks {
        let picks: Picks = Rc::default();
        let p = picks.clone();
        u.downcast_mut::<Glass>(g).unwrap().on_pick = Some(Rc::new(move |_, x, y, t| p.borrow_mut().push((x, y, t))));
        picks
    }

    fn down(u: &mut Ui, g: WidgetId, x: f32, y: f32) {
        u.with_widget(g, |w, cx| w.on_pointer_down(cx, g, x, y, 1));
    }

    // glass_test.go TestGlassPick
    #[test]
    fn glass_pick() {
        let mut u = fake_ui();
        let f = fixture(&mut u);
        let picks = record_picks(&mut u, f.g);
        for (x, y) in [(60.0, 55.0), (25.0, 90.0), (390.0, 290.0), (215.0, 35.0)] {
            down(&mut u, f.g, x, y);
        }
        assert_eq!(*picks.borrow(), vec![(60.0, 55.0, 3), (25.0, 90.0, 2), (390.0, 290.0, 1), (215.0, 35.0, 5)]);
    }

    // TestGlassClip
    #[test]
    fn glass_clip() {
        let mut u = fake_ui();
        let f = fixture(&mut u);
        let outside = label(&mut u, "x", Rect::new(350.0, 200.0, 40.0, 20.0));
        let clipped = u.kids(f.root).iter().copied().find(|&k| u.core(k).unwrap().clips).unwrap();
        u.add(clipped, outside);
        f.ids.borrow_mut().insert(outside, 9);
        let picks = record_picks(&mut u, f.g);
        down(&mut u, f.g, 360.0, 210.0);
        assert_eq!(picks.borrow()[0].2, 1, "clipped-out child must resolve to root");
    }

    // TestGlassDrop
    #[test]
    fn glass_drop() {
        let mut u = fake_ui();
        let f = fixture(&mut u);
        assert!(!u.interactive(f.g), "an unsubscribed glass must not intercept input");
        let drops = Rc::new(RefCell::new(vec![]));
        let d = drops.clone();
        {
            let g = u.downcast_mut::<Glass>(f.g).unwrap();
            g.on_pick = Some(Rc::new(|_, _, _, _| {}));
            g.on_drop_at = Some(Rc::new(move |_, x, y| d.borrow_mut().push((x, y))));
        }
        assert!(u.interactive(f.g), "a subscribed glass intercepts input");
        down(&mut u, f.g, 10.0, 10.0);
        u.with_widget(f.g, |w, cx| w.on_pointer_up(cx, f.g, 30.0, 40.0));
        assert_eq!(*drops.borrow(), vec![(30.0, 40.0)]);
        u.with_widget(f.g, |w, cx| w.on_pointer_up(cx, f.g, 50.0, 50.0));
        assert_eq!(drops.borrow().len(), 1, "release without press must not drop");
    }

    // TestGlassRightDrag
    #[test]
    fn glass_right_drag() {
        let mut u = fake_ui();
        let f = fixture(&mut u);
        u.set_root(f.root);
        let log = Rc::new(RefCell::new(Vec::<String>::new()));
        {
            let (l1, l2, l3) = (log.clone(), log.clone(), log.clone());
            let g = u.downcast_mut::<Glass>(f.g).unwrap();
            g.on_r_pick = Some(Rc::new(move |_, x, y| l1.borrow_mut().push(format!("pick {x},{y}"))));
            g.on_r_drag_to = Some(Rc::new(move |_, x, y| l2.borrow_mut().push(format!("drag {x},{y}"))));
            g.on_r_drop_at = Some(Rc::new(move |_, x, y| l3.borrow_mut().push(format!("drop {x},{y}"))));
        }
        let t0 = Instant::now();
        u.set_clock(Some(t0));
        assert!(u.right_down(60.0, 55.0), "right press over a subscribed glass must capture");
        u.pointer_move(80.0, 70.0);
        u.set_clock(Some(t0 + 2 * DRAG_COALESCE));
        u.pointer_move(100.0, 90.0);
        u.right_up(120.0, 110.0);
        assert_eq!(*log.borrow(), vec!["pick 60,55", "drag 100,90", "drop 120,110"]);
        u.downcast_mut::<Glass>(f.g).unwrap().on_r_pick = None;
        assert!(!u.right_down(60.0, 55.0), "right press over an unsubscribed glass must not capture");
    }

    // TestGlassFocus
    #[test]
    fn glass_focus() {
        let mut u = fake_ui();
        let f = fixture(&mut u);
        u.set_root(f.root);
        assert!(!u.focusable(f.g) && u.semantics_of(f.g).is_none(), "glass without OnPick is focusable or has semantics");
        let picks = record_picks(&mut u, f.g);
        u.key_down(&Key::named("Tab"));
        assert!(u.is_focused(f.g), "tab did not focus the glass");
        u.key_down(&Key::named("Enter"));
        u.key_down(&Key::named(" "));
        let p = picks.borrow();
        assert!(p.len() == 2 && p[0] == (200.0, 150.0, 1), "picks = {p:?}, want two at the center on the root");
        assert_eq!(u.semantics_of(f.g).map(|s| s.role), Some(Role::Button));
    }

    // TestGlassClickEnter
    #[test]
    fn glass_click_enter() {
        let mut u = fake_ui();
        let f = fixture(&mut u);
        u.set_root(f.root);
        u.key_combos = HashMap::from([("enter".to_string(), 42)]);
        let combos = Rc::new(RefCell::new(vec![]));
        let c = combos.clone();
        u.on_key_combo = Some(Rc::new(move |_, id| c.borrow_mut().push(id)));
        let picks = record_picks(&mut u, f.g);
        u.pointer_down(60.0, 55.0);
        u.pointer_up(60.0, 55.0);
        u.key_down(&Key::named("Enter"));
        assert!(
            picks.borrow().len() == 1 && combos.borrow().len() == 1,
            "after a click enter picked {} times and fired {:?}; want the click's pick only and the enter combo",
            picks.borrow().len(),
            combos.borrow()
        );
    }

    // glasshover_test.go TestGlassHover
    #[test]
    fn glass_hover() {
        let mut u = fake_ui();
        let mut g = Glass::new();
        g.hover_fill = Some(caution_gfx::hex("#223344"));
        let id = u.create(g);
        u.set_bounds(id, Rect::new(0.0, 0.0, 40.0, 20.0));
        let paint = |u: &mut Ui| {
            let mut dl = DisplayList::new();
            u.with_widget(id, |w, cx| w.paint_self(cx, id, &mut dl));
            dl.cmds.len()
        };
        let idle = paint(&mut u);
        u.with_widget(id, |w, cx| w.on_hover_change(cx, id, true));
        let hot = paint(&mut u);
        assert!(idle == 0 && hot > 0, "idle painted {idle} commands, hovered {hot}; want 0 and some");
    }

    #[test]
    fn wheel_coalesces() {
        let mut u = fake_ui();
        let f = fixture(&mut u);
        let got = Rc::new(RefCell::new(vec![]));
        let g2 = got.clone();
        u.downcast_mut::<Glass>(f.g).unwrap().on_wheel_at = Some(Rc::new(move |_, _, _, dx, dy| g2.borrow_mut().push((dx, dy))));
        let t0 = Instant::now();
        u.set_clock(Some(t0));
        u.with::<Glass, _>(f.g, |g, cx| {
            g.wheel_at(cx, f.g, 5.0, 5.0, 0.0, 3.0);
            g.wheel_at(cx, f.g, 5.0, 5.0, 0.0, 4.0);
        });
        u.set_clock(Some(t0 + DRAG_COALESCE));
        u.with::<Glass, _>(f.g, |g, cx| g.wheel_at(cx, f.g, 5.0, 5.0, 1.0, 5.0));
        assert_eq!(*got.borrow(), vec![(0.0, 3.0), (1.0, 9.0)]);
    }
}
