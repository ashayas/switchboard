//! Port of terminal/ui/contextmenu.go: right-click context menus, selection
//! context menus, and pointer-down pop menus attached to widgets.

use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use caution_gfx::{corner_radius, DisplayList, Font, FontOpts, Rect, RectOpts, BLACK};

use crate::theme::{color, T};
use crate::widgets::paint_check;
use crate::{metrics, ContextItem, IdCallback, Ui, Widget, WidgetId};

static CTX_FONT: LazyLock<Font> = LazyLock::new(|| Font::new(13.0, FontOpts::default()));

fn ctx_row_h() -> f32 {
    metrics().row_height
}

pub(crate) const CTX_SEP_H: f32 = 9.0;
pub(crate) const CTX_PAD: f32 = 6.0;

pub struct ContextMenu {
    items: Vec<ContextItem>,
    titles: Vec<Arc<str>>,
    on_pick: IdCallback,
    pub(crate) hover_row: i32,
    checks: bool,
}

impl ContextMenu {
    pub fn items(&self) -> &[ContextItem] {
        &self.items
    }

    /// Go `UI.newContextMenu`: measures items and computes popover size.
    fn new(ui: &Ui, items: Vec<ContextItem>, on_pick: IdCallback, min_w: f32) -> (Self, f32, f32) {
        let checks = items.iter().any(|it| it.checked);
        let text_x = if checks { 26.0 } else { 14.0 };
        let mut w = 140.0f32.max(min_w);
        let mut h = CTX_PAD * 2.0;
        let mut titles = Vec::with_capacity(items.len());
        for it in &items {
            titles.push(Arc::from(it.title.as_str()));
            if it.sep {
                h += CTX_SEP_H;
                continue;
            }
            h += ctx_row_h();
            w = w.max(ui.measure(&CTX_FONT, &it.title).width.ceil() + text_x + 26.0);
        }
        (ContextMenu { items, titles, on_pick, hover_row: -1, checks }, w.min(340.0), h)
    }

    fn text_x(&self) -> f32 {
        if self.checks {
            26.0
        } else {
            14.0
        }
    }

    fn row_at(&self, b: Rect, abs_y: f32) -> i32 {
        let mut y = b.y + CTX_PAD;
        for (i, it) in self.items.iter().enumerate() {
            let h = if it.sep { CTX_SEP_H } else { ctx_row_h() };
            if abs_y >= y && abs_y < y + h {
                return if it.sep || it.disabled { -1 } else { i as i32 };
            }
            y += h;
        }
        -1
    }
}

impl Widget for ContextMenu {
    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let mx = metrics();
        let b = cx.bounds(id);
        dl.shadow(b, BLACK.with_alpha(0.45), 24.0, corner_radius(mx.radius_popover), 0.0, 10.0);
        dl.rect(
            b,
            color(T::Panel),
            RectOpts { radius: corner_radius(mx.radius_popover), border_width: mx.border_width, border_color: Some(color(T::Edge)) },
        );
        let rh = ctx_row_h();
        let tx = self.text_x();
        let mut y = b.y + CTX_PAD;
        for (i, it) in self.items.iter().enumerate() {
            if it.sep {
                dl.fill(Rect::new(b.x + 8.0, y + CTX_SEP_H / 2.0, b.w - 16.0, mx.border_width), color(T::EdgeSoft), Default::default());
                y += CTX_SEP_H;
                continue;
            }
            if i as i32 == self.hover_row {
                dl.fill(Rect::new(b.x + 4.0, y, b.w - 8.0, rh), color(T::Accent).with_alpha(0.25), corner_radius(mx.radius_control));
            }
            let ink = if it.disabled { color(T::InkDim) } else { color(T::Ink) };
            let mm = cx.measure(&CTX_FONT, &it.title);
            dl.text(self.titles[i].clone(), b.x + tx, y + (rh - (mm.ascent + mm.descent)) / 2.0, CTX_FONT.clone(), ink);
            if it.checked {
                paint_check(dl, b.x + 14.0, y + rh / 2.0, color(T::Accent));
            }
            y += rh;
        }
    }

    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, _x: f32, y: f32, _detail: i32) {
        let i = self.row_at(cx.bounds(id), y);
        if i < 0 {
            return;
        }
        let item_id = self.items[i as usize].id;
        cx.dismiss_overlay();
        cx.widget_sound(id, "select");
        cx.remove(id);
        (self.on_pick.clone())(cx, item_id);
    }

    fn on_pointer_hover(&mut self, cx: &mut Ui, id: WidgetId, _x: f32, y: f32) {
        let i = self.row_at(cx.bounds(id), y);
        if i != self.hover_row {
            self.hover_row = i;
            cx.invalidate_widget(id);
        }
    }
}

fn selection_within(ui: &Ui, w: WidgetId) -> Option<(i32, i32)> {
    let sel = ui.sel?;
    if sel.start == sel.end {
        return None;
    }
    if ui.is_ancestor(w, sel.owner) {
        Some((sel.start.min(sel.end), sel.start.max(sel.end)))
    } else {
        None
    }
}

/// Go `UI.openContextMenu`.
pub(crate) fn open_context_menu(ui: &mut Ui, items: Vec<ContextItem>, on_pick: IdCallback, x: f32, y: f32) {
    if let Some(old) = ui.overlay.filter(|&ov| ui.is::<ContextMenu>(ov)) {
        ui.overlay = None;
        ui.remove(old);
    }
    let (menu, w, h) = ContextMenu::new(ui, items, on_pick, 0.0);
    let px = x.min(ui.view_w() - w - 8.0).max(8.0);
    let mut py = y;
    if y + h > ui.view_h() - 8.0 {
        py = (y - h).max(8.0);
    }
    let mid = ui.create(menu);
    ui.set_bounds(mid, Rect::new(px, py, w, h));
    ui.open_overlay(mid);
    ui.sound("open");
}

/// Go `UI.contextClick`: walks from the hit widget up to root, preferring
/// `selection_items` when an active selection lies inside the widget.
pub(crate) fn context_click(ui: &mut Ui, x: f32, y: f32) {
    ui.clear_tip();
    let old = ui.overlay.filter(|&ov| ui.is::<ContextMenu>(ov));
    ui.dismiss_overlay();
    if let Some(ov) = old {
        ui.remove(ov);
    }
    let hit = ui.root.and_then(|r| ui.hit_test(r, x, y));
    let mut cur = hit;
    while let Some(w) = cur {
        if let Some((s, e)) = selection_within(ui, w) {
            if let Some((items, pick)) = ui
                .core(w)
                .filter(|c| !c.selection_items.is_empty())
                .map(|c| (c.selection_items.clone(), c.on_selection_pick.clone()))
            {
                let on_pick: IdCallback = match pick {
                    Some(f) => Rc::new(move |u, id| f(u, id, s, e)),
                    None => Rc::new(|_, _| {}),
                };
                open_context_menu(ui, items, on_pick, x, y);
                return;
            }
        }
        if let Some((items, pick)) = ui
            .core(w)
            .filter(|c| !c.context_items.is_empty())
            .map(|c| (c.context_items.clone(), c.on_context_pick.clone()))
        {
            let on_pick = pick.unwrap_or_else(|| Rc::new(|_, _| {}));
            open_context_menu(ui, items, on_pick, x, y);
            return;
        }
        cur = ui.parent(w);
    }
}

/// Go `UI.openPopMenu`: opens a popup menu anchored below (or above) `owner`.
pub(crate) fn open_pop_menu(ui: &mut Ui, owner: WidgetId) {
    let Some((items, pick, a)) = ui.core(owner).map(|c| {
        (
            c.pop_menu_items.clone(),
            c.on_pop_menu_pick.clone().unwrap_or_else(|| Rc::new(|_, _| {})),
            c.bounds,
        )
    }) else {
        return;
    };
    if let Some(old) = ui.overlay.filter(|&ov| ui.is::<ContextMenu>(ov)) {
        ui.overlay = None;
        ui.remove(old);
    }
    let (menu, w, h) = ContextMenu::new(ui, items, pick, a.w);
    let px = a.x.min(ui.view_w() - w - 8.0).max(8.0);
    let mut py = a.y + a.h + 4.0;
    if py + h > ui.view_h() - 8.0 {
        py = (a.y - 4.0 - h).max(8.0);
    }
    let mid = ui.create(menu);
    ui.set_bounds(mid, Rect::new(px, py, w, h));
    ui.open_overlay(mid);
    ui.sound("open");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::richtext::{RichText, Span};
    use crate::testutil::{click, fake_ui, mount, rich_ui};
    use crate::widgets::{Button, Label, Panel};
    use crate::Anchors;
    use caution_gfx::{Font, FontOpts};
    use std::cell::RefCell;

    fn item(id: i32, title: &str) -> ContextItem {
        ContextItem { id, title: title.into(), ..Default::default() }
    }

    fn menu_titles(u: &Ui) -> Option<Vec<String>> {
        let ov = u.overlay?;
        let m = u.downcast::<ContextMenu>(ov)?;
        Some(m.items().iter().map(|it| it.title.clone()).collect())
    }

    fn mount_rich(u: &mut Ui, w: f32, spans: Vec<Span>) -> WidgetId {
        let r = RichText::new(Font::new(13.0, FontOpts::default()), None).with_spans(spans);
        let r = u.create(r);
        u.core_mut(r).unwrap().anchors = Some(Anchors { left: Some(0.0), right: Some(0.0), top: Some(0.0), ..Default::default() });
        let root = u.create(Panel::new());
        u.add(root, r);
        u.set_root(root);
        u.build_frame(w, 300.0);
        r
    }

    // selectionmenu_test.go TestSelectionMenu
    #[test]
    fn selection_menu() {
        let mut u = rich_ui();
        let r = mount_rich(
            &mut u,
            200.0,
            vec![Span { text: "foo ".into(), ..Default::default() }, Span { text: "bar".into(), bold: true, ..Default::default() }],
        );
        u.downcast_mut::<RichText>(r).unwrap().selectable = true;
        let root = u.root.unwrap();
        let got: Rc<RefCell<Vec<(i32, i32, i32)>>> = Rc::default();
        let g = got.clone();
        {
            let row = u.core_mut(root).unwrap();
            row.context_items = vec![item(1, "Copy message")];
            row.selection_items = vec![item(1, "Copy"), item(2, "Copy as Markdown")];
            row.on_selection_pick = Some(Rc::new(move |_, id, start, end| g.borrow_mut().push((id, start, end))));
        }

        u.context_click(10.0, 5.0);
        assert_eq!(menu_titles(&u), Some(vec!["Copy message".into()]), "with nothing selected");
        u.close_overlay();

        // Double-click "bar"
        click(&mut u, 35.0, 5.0);
        click(&mut u, 35.0, 5.0);
        assert_eq!(u.selected_text(), "bar");

        u.context_click(10.0, 5.0);
        assert_eq!(menu_titles(&u), Some(vec!["Copy".into(), "Copy as Markdown".into()]), "with bar selected");

        // Click row 1 ("Copy as Markdown") in the open context menu
        let ov = u.overlay.unwrap();
        let b = u.bounds(ov);
        click(&mut u, b.x + 20.0, b.y + CTX_PAD + ctx_row_h() + 10.0);
        assert_eq!(*got.borrow(), vec![(2, 4, 7)]);
        assert!(u.overlay.is_none(), "picking must dismiss the context menu");
    }

    #[test]
    fn context_menu_bubbles_and_picks() {
        let mut u = fake_ui();
        let root = u.create(Panel::new());
        let child = u.create(Label::new("hello", Font::new(13.0, FontOpts::default()), None));
        u.core_mut(child).unwrap().frame = Some(Rect::new(20.0, 20.0, 100.0, 30.0));
        u.add(root, child);

        let picked = Rc::new(RefCell::new(Vec::<i32>::new()));
        let p = picked.clone();
        let sounds = Rc::new(RefCell::new(Vec::<String>::new()));
        let s = sounds.clone();
        u.sounds.insert("open".into(), "open".into());
        u.sounds.insert("select".into(), "select".into());
        u.play_sound = Some(Box::new(move |name| s.borrow_mut().push(name.to_string())));

        {
            let c = u.core_mut(root).unwrap();
            c.context_items = vec![
                item(10, "Open"),
                ContextItem { sep: true, ..Default::default() },
                ContextItem { id: 20, title: "Disabled".into(), disabled: true, ..Default::default() },
                ContextItem { id: 30, title: "Checked".into(), checked: true, ..Default::default() },
            ];
            c.on_context_pick = Some(Rc::new(move |_, id| p.borrow_mut().push(id)));
        }
        mount(&mut u, root);
        let nodes = u.node_count();

        // Right-click on child without its own context_items bubbles to root.
        u.context_click(40.0, 30.0);
        let ov = u.overlay.expect("context menu opened");
        let b = u.bounds(ov);
        assert_eq!(b.x, 40.0);
        assert_eq!(b.y, 30.0);
        assert_eq!(b.h, CTX_PAD * 2.0 + 3.0 * ctx_row_h() + CTX_SEP_H);
        assert_eq!(u.downcast::<ContextMenu>(ov).unwrap().text_x(), 26.0);

        // Hover over separator and disabled item clears hover_row; hover over normal item sets it.
        u.pointer_move(b.x + 20.0, b.y + CTX_PAD + 10.0);
        assert_eq!(u.downcast::<ContextMenu>(ov).unwrap().hover_row, 0);
        u.pointer_move(b.x + 20.0, b.y + CTX_PAD + ctx_row_h() + 2.0); // separator
        assert_eq!(u.downcast::<ContextMenu>(ov).unwrap().hover_row, -1);
        u.pointer_move(b.x + 20.0, b.y + CTX_PAD + ctx_row_h() + CTX_SEP_H + 10.0); // disabled
        assert_eq!(u.downcast::<ContextMenu>(ov).unwrap().hover_row, -1);

        // Clicking separator or disabled item does not pick or close.
        click(&mut u, b.x + 20.0, b.y + CTX_PAD + ctx_row_h() + 2.0);
        click(&mut u, b.x + 20.0, b.y + CTX_PAD + ctx_row_h() + CTX_SEP_H + 10.0);
        assert!(picked.borrow().is_empty());
        assert!(u.overlay.is_some());

        // Paint exercises shadow, panel rect, separator, hover fill, disabled ink, checkmark.
        u.pointer_move(b.x + 20.0, b.y + CTX_PAD + ctx_row_h() * 2.0 + CTX_SEP_H + 10.0);
        assert_eq!(u.downcast::<ContextMenu>(ov).unwrap().hover_row, 3);
        let cmds = u.build_frame(800.0, 600.0);
        assert!(!cmds.cmds.is_empty());

        // Click the checked item (row 3) -> picks 30, closes overlay, frees node.
        click(&mut u, b.x + 20.0, b.y + CTX_PAD + ctx_row_h() * 2.0 + CTX_SEP_H + 10.0);
        assert_eq!(*picked.borrow(), vec![30]);
        assert!(u.overlay.is_none());
        assert_eq!(u.node_count(), nodes, "context menu node must be freed on pick");
        assert_eq!(*sounds.borrow(), vec!["open", "select"]);
    }

    #[test]
    fn context_menu_flips_near_edges() {
        let mut u = fake_ui();
        let root = u.create(Panel::new());
        u.core_mut(root).unwrap().context_items = vec![item(1, "One"), item(2, "Two")];
        mount(&mut u, root);

        u.context_click(790.0, 590.0);
        let b = u.bounds(u.overlay.unwrap());
        assert_eq!(b.x, 800.0 - b.w - 8.0, "clamped right");
        assert_eq!(b.y, 590.0 - b.h, "flipped above pointer near bottom");
    }

    #[test]
    fn pop_menu_anchors_below_and_flips_above() {
        let mut u = fake_ui();
        let root = u.create(Panel::new());
        let btn = u.create(Button::new("More"));
        let picked = Rc::new(RefCell::new(Vec::<i32>::new()));
        let p = picked.clone();
        {
            let c = u.core_mut(btn).unwrap();
            c.frame = Some(Rect::new(50.0, 40.0, 180.0, 30.0));
            c.pop_menu_items = vec![item(7, "Alpha"), item(8, "Beta")];
            c.on_pop_menu_pick = Some(Rc::new(move |_, id| p.borrow_mut().push(id)));
        }
        u.add(root, btn);
        mount(&mut u, root);

        // Pointer-down on a widget with pop_menu_items opens the pop menu below it.
        u.pointer_down(80.0, 55.0);
        let b = u.bounds(u.overlay.expect("pop menu opened"));
        assert_eq!(b.x, 50.0);
        assert_eq!(b.y, 40.0 + 30.0 + 4.0);
        assert_eq!(b.w, 180.0, "pop menu width is at least owner width");

        // Click first item -> picks 7.
        click(&mut u, b.x + 20.0, b.y + CTX_PAD + 10.0);
        assert_eq!(*picked.borrow(), vec![7]);
        assert!(u.overlay.is_none());

        // Move button near the bottom so the pop menu must flip above it.
        u.core_mut(btn).unwrap().frame = Some(Rect::new(50.0, 560.0, 180.0, 30.0));
        u.invalidate_all();
        u.build_frame(800.0, 600.0);
        u.pointer_down(80.0, 575.0);
        let b2 = u.bounds(u.overlay.expect("pop menu reopened"));
        assert_eq!(b2.y, 560.0 - 4.0 - b2.h, "pop menu flips above owner near bottom");
    }
}
