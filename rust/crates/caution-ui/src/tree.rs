//! Node storage: a generational arena of (Core, Box<dyn Widget>) slots owned by
//! `Ui` (replaces Go's pointer graph of `Widget`s with `Core.Parent/Kids`).
//!
//! Ids are stable for a node's lifetime; freed slots are reused with a bumped
//! generation, so stale ids (e.g. a removed focused widget) resolve to None.
//! Structural ops (wire insert/set/move/remove) are O(kids of the parent).

use crate::ui::Ui;
use crate::widget::{Core, Widget, WidgetId};

pub(crate) const W_CUSTOM_INTRINSIC: u8 = 1 << 0;
pub(crate) const W_MAY_WRAP: u8 = 1 << 1;
pub(crate) const W_CUSTOM_LAYOUT: u8 = 1 << 2;

#[inline]
fn widget_flags(w: &dyn Widget) -> u8 {
    let mut f = 0u8;
    if w.has_custom_intrinsic_size() {
        f |= W_CUSTOM_INTRINSIC;
    }
    if w.may_wrap() {
        f |= W_MAY_WRAP;
    }
    if w.has_custom_layout() {
        f |= W_CUSTOM_LAYOUT;
    }
    f
}

pub(crate) struct Slot {
    pub(crate) gen: u32,
    pub(crate) live: bool,
    pub(crate) flags: u8,
    pub(crate) core: Core,
    pub(crate) widget: Option<Box<dyn Widget>>,
}

#[derive(Default)]
pub struct Tree {
    pub(crate) slots: Vec<Slot>,
    free: Vec<u32>,
}

impl Tree {
    pub fn alloc(&mut self, w: Box<dyn Widget>, core: Core) -> WidgetId {
        let flags = widget_flags(&*w);
        if let Some(idx) = self.free.pop() {
            let s = &mut self.slots[idx as usize];
            s.gen = s.gen.wrapping_add(1);
            s.live = true;
            s.flags = flags;
            s.core = core;
            s.widget = Some(w);
            return WidgetId { idx, gen: s.gen };
        }
        let idx = self.slots.len() as u32;
        self.slots.push(Slot { gen: 1, live: true, flags, core, widget: Some(w) });
        WidgetId { idx, gen: 1 }
    }

    #[inline]
    pub(crate) fn slot(&self, id: WidgetId) -> Option<&Slot> {
        self.slots.get(id.idx as usize).filter(|s| s.live && s.gen == id.gen)
    }
    #[inline]
    pub(crate) fn slot_mut(&mut self, id: WidgetId) -> Option<&mut Slot> {
        self.slots.get_mut(id.idx as usize).filter(|s| s.live && s.gen == id.gen)
    }
    #[inline]
    pub fn contains(&self, id: WidgetId) -> bool {
        self.slot(id).is_some()
    }
    #[inline]
    pub fn core(&self, id: WidgetId) -> Option<&Core> {
        self.slot(id).map(|s| &s.core)
    }
    #[inline]
    pub fn core_mut(&mut self, id: WidgetId) -> Option<&mut Core> {
        self.slot_mut(id).map(|s| &mut s.core)
    }
    pub fn len(&self) -> usize {
        self.slots.len() - self.free.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn free_subtree(&mut self, id: WidgetId) {
        let Some(s) = self.slot_mut(id) else { return };
        let kids = std::mem::take(&mut s.core.kids);
        s.live = false;
        s.widget = None;
        s.core = Core::default();
        self.free.push(id.idx);
        for k in kids {
            self.free_subtree(k);
        }
    }
}

impl Ui {
    // ---------------- creation ----------------

    /// Allocate a detached node. Attach it with `add`/`insert_kid`, or make it
    /// the root/overlay/banner.
    pub fn create<W: Widget>(&mut self, w: W) -> WidgetId {
        self.create_with(w, Core::default())
    }
    pub fn create_with<W: Widget>(&mut self, w: W, core: Core) -> WidgetId {
        self.tree.alloc(Box::new(w), core)
    }
    pub fn create_boxed(&mut self, w: Box<dyn Widget>, core: Core) -> WidgetId {
        self.tree.alloc(w, core)
    }

    // ---------------- access ----------------

    #[inline]
    pub fn exists(&self, id: WidgetId) -> bool {
        self.tree.contains(id)
    }
    #[inline]
    pub fn core(&self, id: WidgetId) -> Option<&Core> {
        self.tree.core(id)
    }
    #[inline]
    pub fn core_mut(&mut self, id: WidgetId) -> Option<&mut Core> {
        self.invalidate_anim(id);
        self.tree.core_mut(id)
    }
    #[inline]
    pub fn bounds(&self, id: WidgetId) -> caution_gfx::Rect {
        self.core(id).map(|c| c.bounds).unwrap_or_default()
    }
    #[inline]
    pub fn parent(&self, id: WidgetId) -> Option<WidgetId> {
        self.core(id).and_then(|c| c.parent)
    }
    #[inline]
    pub fn kids(&self, id: WidgetId) -> &[WidgetId] {
        self.core(id).map(|c| c.kids.as_slice()).unwrap_or(&[])
    }
    #[inline]
    pub fn kid_count(&self, id: WidgetId) -> usize {
        self.kids(id).len()
    }
    #[inline]
    pub fn kid(&self, id: WidgetId, i: usize) -> Option<WidgetId> {
        self.kids(id).get(i).copied()
    }
    /// Borrow the widget (None while it is executing one of its own methods).
    pub fn widget(&self, id: WidgetId) -> Option<&dyn Widget> {
        self.tree.slot(id).and_then(|s| s.widget.as_deref())
    }
    pub fn widget_mut(&mut self, id: WidgetId) -> Option<&mut (dyn Widget + 'static)> {
        self.tree.slot_mut(id).and_then(|s| s.widget.as_deref_mut())
    }
    /// Go type assertion `w.(*T)`.
    pub fn downcast<T: Widget>(&self, id: WidgetId) -> Option<&T> {
        self.widget(id)?.as_any().downcast_ref::<T>()
    }
    pub fn downcast_mut<T: Widget>(&mut self, id: WidgetId) -> Option<&mut T> {
        self.widget_mut(id)?.as_any_mut().downcast_mut::<T>()
    }
    pub fn is<T: Widget>(&self, id: WidgetId) -> bool {
        self.downcast::<T>(id).is_some()
    }

    /// Take the widget out of its slot and run `f(widget, ui)`; the standard way
    /// to call a `&mut self` trait method from outside. None if the id is stale
    /// or the widget is already executing (re-entrant self call).
    #[inline]
    pub fn with_widget<R>(&mut self, id: WidgetId, f: impl FnOnce(&mut dyn Widget, &mut Ui) -> R) -> Option<R> {
        let mut w = self.tree.slot_mut(id)?.widget.take()?;
        let r = f(&mut *w, self);
        if let Some(s) = self.tree.slot_mut(id) {
            s.widget = Some(w);
        }
        Some(r)
    }
    /// `with_widget` + downcast.
    pub fn with<T: Widget, R>(&mut self, id: WidgetId, f: impl FnOnce(&mut T, &mut Ui) -> R) -> Option<R> {
        let mut w = self.tree.slot_mut(id)?.widget.take()?;
        let r = w.as_any_mut().downcast_mut::<T>().map(|t| f(t, self));
        if let Some(s) = self.tree.slot_mut(id) {
            s.widget = Some(w);
        }
        r
    }

    // ---------------- structure ----------------

    /// Go `Core.Add`: append `kid` to `parent`.
    pub fn add(&mut self, parent: WidgetId, kid: WidgetId) {
        let n = self.kid_count(parent);
        self.insert_kid(parent, kid, n);
    }

    /// Insert `kid` at `index` (clamped) under `parent`, detaching it from any
    /// previous parent first. Marks layout dirty. Does not NoteStructural.
    pub fn insert_kid(&mut self, parent: WidgetId, kid: WidgetId, index: usize) {
        if !self.exists(parent) || !self.exists(kid) || parent == kid {
            return;
        }
        self.detach(kid);
        if let Some(c) = self.tree.core_mut(kid) {
            c.parent = Some(parent);
        }
        if let Some(p) = self.tree.core_mut(parent) {
            let i = index.min(p.kids.len());
            p.kids.insert(i, kid);
        }
        self.invalidate_anim(parent);
        self.invalidate_layout(parent);
    }

    /// Unlink `kid` from its parent (node stays alive).
    pub fn detach(&mut self, kid: WidgetId) {
        let Some(p) = self.parent(kid) else { return };
        if let Some(pc) = self.tree.core_mut(p) {
            if let Some(i) = pc.kids.iter().position(|&k| k == kid) {
                pc.kids.remove(i);
            }
        }
        if let Some(c) = self.tree.core_mut(kid) {
            c.parent = None;
        }
        self.invalidate_anim(p);
        self.invalidate_layout(p);
    }

    /// Wire `move`: reparent/reorder. Refuses (false) if `parent` is `w` or a
    /// descendant of it.
    pub fn move_kid(&mut self, w: WidgetId, parent: WidgetId, index: usize) -> bool {
        if !self.exists(w) || !self.exists(parent) || self.is_ancestor(w, parent) {
            return false;
        }
        self.insert_kid(parent, w, index);
        true
    }

    /// True if `a` is `n` or an ancestor of `n`.
    pub fn is_ancestor(&self, a: WidgetId, n: WidgetId) -> bool {
        let mut cur = Some(n);
        while let Some(c) = cur {
            if c == a {
                return true;
            }
            cur = self.parent(c);
        }
        false
    }

    /// Detach and free `id` and its whole subtree. Ids become stale.
    pub fn remove(&mut self, id: WidgetId) {
        self.detach(id);
        self.tree.free_subtree(id);
    }

    /// Visit `id` and all descendants, pre-order (e.g. to prune id maps before `remove`).
    pub fn for_each_in_subtree(&self, id: WidgetId, f: &mut dyn FnMut(WidgetId)) {
        if !self.exists(id) {
            return;
        }
        f(id);
        for &k in self.kids(id) {
            self.for_each_in_subtree(k, f);
        }
    }

    pub fn node_count(&self) -> usize {
        self.tree.len()
    }
}
