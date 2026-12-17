//! Port of terminal/ui/menubar.go: the in-window menu bar, its dropdown popovers,
//! menu shortcut combos and their labels. `Ui::set_menubar` lives here; the
//! visibility hooks (`bar`, `toggle_menubar`, `hide_menubar`) are in ui.rs.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use caution_gfx::{corner_radius, DisplayList, Font, FontOpts, Rect, RectOpts, BLACK};

use crate::theme::{color, T};
use crate::widgets::paint_check;
use crate::{metrics, IdCallback, Ui, Widget, WidgetId};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuSpec {
    pub title: Arc<str>,
    pub items: Vec<MenuItemSpec>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuItemSpec {
    pub id: i32,
    pub title: Arc<str>,
    pub key: Arc<str>,
    pub sep: bool,
    pub items: Vec<MenuItemSpec>,
    pub checked: bool,
    pub disabled: bool,
}

fn mb_row_h() -> f32 {
    metrics().row_height
}

static BAR_FONT: LazyLock<Font> = LazyLock::new(|| Font::new(13.0, FontOpts::default()));
static SECTION_FONT: LazyLock<Font> = LazyLock::new(|| Font::new(11.0, FontOpts::default()));

const TITLE_PAD: f32 = 10.0;
pub(crate) const MB_SEP_H: f32 = 9.0;
pub(crate) const MB_PAD: f32 = 6.0;

impl Ui {
    /// Go `UI.SetMenubar`. Menus without items are dropped; none left clears the bar.
    /// `on_pick(ui, item_id)` runs for clicks and shortcuts.
    pub fn set_menubar(&mut self, menus: Vec<MenuSpec>, on_pick: IdCallback) {
        let with_items: Vec<MenuSpec> = menus.into_iter().filter(|m| !m.items.is_empty()).collect();
        let had = self.menubar.take();
        if let Some(old) = had {
            if let Some(p) = self.downcast::<MenuBar>(old).and_then(|m| m.popover) {
                if self.overlay == Some(p) {
                    self.overlay = None;
                }
                self.remove(p);
            }
            self.remove(old);
        }
        if !with_items.is_empty() {
            // Go keeps `shown` from the previous bar
            if had.is_none() {
                self.menubar_shown = false;
            }
            let mb = self.create(MenuBar { menus: with_items, on_pick, hover_idx: -1, open_idx: -1, popover: None });
            self.menubar = Some(mb);
        }
        self.invalidate_all();
    }
}

fn finds(items: &[MenuItemSpec], id: i32) -> bool {
    items.iter().any(|it| if it.items.is_empty() { it.id == id && !it.disabled } else { finds(&it.items, id) })
}

pub struct MenuBar {
    menus: Vec<MenuSpec>,
    on_pick: IdCallback,
    pub(crate) hover_idx: i32,
    pub(crate) open_idx: i32,
    popover: Option<WidgetId>,
}

impl MenuBar {
    pub fn menus(&self) -> &[MenuSpec] {
        &self.menus
    }

    /// Go `Combos()`: canonical combo → item id for enabled leaf items.
    pub fn combos(&self) -> HashMap<String, i32> {
        fn walk(items: &[MenuItemSpec], out: &mut HashMap<String, i32>) {
            for it in items {
                if !it.items.is_empty() {
                    walk(&it.items, out);
                } else {
                    let combo = canonical_menu_combo(&it.key);
                    if it.id != 0 && !it.disabled && !combo.is_empty() {
                        out.insert(combo, it.id);
                    }
                }
            }
        }
        let mut out = HashMap::new();
        for m in &self.menus {
            walk(&m.items, &mut out);
        }
        out
    }

    fn open(&mut self, cx: &mut Ui, id: WidgetId, i: i32) {
        self.open_idx = i;
        if let Some(old) = self.popover.take() {
            cx.remove(old);
        }
        let x = self.title_x(cx, id, i);
        let b = cx.bounds(id);
        let pop = MenuPopover::new(cx, &self.menus[i as usize].items, self.on_pick.clone(), x, b.y + b.h);
        let bounds = pop.bounds;
        let pid = cx.create(pop);
        cx.set_bounds(pid, bounds);
        cx.open_overlay(pid);
        self.popover = Some(pid);
        cx.widget_sound(id, "open");
        cx.invalidate_widget(id);
    }

    fn title_x(&self, cx: &Ui, id: WidgetId, idx: i32) -> f32 {
        let mut x = cx.bounds(id).x + TITLE_PAD;
        for m in &self.menus[..idx as usize] {
            x += title_w(cx, &m.title);
        }
        x
    }

    fn title_at(&self, cx: &Ui, id: WidgetId, abs_x: f32) -> i32 {
        let mut x = cx.bounds(id).x + TITLE_PAD;
        for (i, m) in self.menus.iter().enumerate() {
            let w = title_w(cx, &m.title);
            if abs_x >= x && abs_x < x + w {
                return i as i32;
            }
            x += w;
        }
        -1
    }
}

fn title_w(cx: &Ui, title: &str) -> f32 {
    cx.measure(&BAR_FONT, title).width.ceil() + TITLE_PAD * 2.0
}

impl Widget for MenuBar {
    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        if self.popover.is_some() && cx.overlay != self.popover {
            if let Some(p) = self.popover.take() {
                cx.remove(p);
            }
            self.open_idx = -1;
        }
        let mx = metrics();
        let b = cx.bounds(id);
        dl.fill(b, color(T::Titlebar), Default::default());
        let hair = mx.border_width;
        dl.fill(Rect::new(b.x, b.y + b.h - hair, b.w, hair), color(T::EdgeSoft), Default::default());
        let mut x = b.x + TITLE_PAD;
        for (i, menu) in self.menus.iter().enumerate() {
            let i = i as i32;
            let w = title_w(cx, &menu.title);
            let active = i == self.open_idx;
            let hot = active || i == self.hover_idx;
            if hot {
                let c = if active { color(T::Accent).with_alpha(0.25) } else { color(T::Control) };
                dl.fill(Rect::new(x, b.y + 3.0, w, b.h - 7.0), c, corner_radius(mx.radius_control));
            }
            let run = cx.measure(&BAR_FONT, &menu.title);
            let ink = if hot { color(T::Ink) } else { color(T::InkDim) };
            dl.text(menu.title.clone(), x + TITLE_PAD, b.y + (b.h - 1.0 - (run.ascent + run.descent)) / 2.0, BAR_FONT.clone(), ink);
            x += w;
        }
    }

    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, x: f32, _y: f32, _detail: i32) {
        let i = self.title_at(cx, id, x);
        if i < 0 {
            return;
        }
        if i == self.open_idx {
            cx.close_overlay();
            return;
        }
        self.open(cx, id, i);
    }

    fn on_pointer_hover(&mut self, cx: &mut Ui, id: WidgetId, x: f32, _y: f32) {
        let i = self.title_at(cx, id, x);
        if i != self.hover_idx {
            self.hover_idx = i;
            cx.invalidate_widget(id);
        }
        if self.open_idx >= 0 && i >= 0 && i != self.open_idx {
            self.open(cx, id, i);
        }
    }

    fn on_hover_change(&mut self, cx: &mut Ui, id: WidgetId, hovered: bool) {
        if !hovered && self.hover_idx != -1 {
            self.hover_idx = -1;
            cx.invalidate_widget(id);
        }
    }

    /// The widget half of Go `HideMenubar`.
    fn menubar_reset(&mut self, cx: &mut Ui, _id: WidgetId) {
        if let Some(p) = self.popover.take() {
            if cx.overlay == Some(p) {
                cx.dismiss_overlay();
            }
            cx.remove(p);
        }
        self.open_idx = -1;
        self.hover_idx = -1;
    }

    /// Go `Combos()[combo]` without building the map (same last-wins rule).
    fn menu_combo(&self, combo: &str) -> Option<i32> {
        fn walk(items: &[MenuItemSpec], combo: &str, found: &mut Option<i32>) {
            for it in items {
                if !it.items.is_empty() {
                    walk(&it.items, combo, found);
                } else if it.id != 0 && !it.disabled && !it.key.is_empty() && canonical_menu_combo(&it.key) == combo {
                    *found = Some(it.id);
                }
            }
        }
        let mut found = None;
        for m in &self.menus {
            walk(&m.items, combo, &mut found);
        }
        found
    }

    /// Go `Perform(id)`.
    fn menu_perform(&mut self, cx: &mut Ui, id: WidgetId, item: i32) -> bool {
        if !self.menus.iter().any(|m| finds(&m.items, item)) {
            return false;
        }
        cx.widget_sound(id, "select");
        // ui.hide_menubar() cannot reach this widget while it runs, so reset here too.
        let hiding = cx.menubar == Some(id) && cx.menu_auto_hide && cx.menubar_shown;
        cx.hide_menubar();
        if hiding {
            self.menubar_reset(cx, id);
        }
        (self.on_pick.clone())(cx, item);
        true
    }
}

#[derive(Clone, Debug)]
struct MenuRow {
    item: MenuItemSpec,
    indent: i32,
    section: bool,
    /// ComboLabel(item.key), built once.
    key_label: Arc<str>,
}

pub struct MenuPopover {
    rows: Vec<MenuRow>,
    on_pick: IdCallback,
    pub(crate) hover_row: i32,
    gutter: f32,
    bounds: Rect,
}

impl MenuPopover {
    /// Go `openMenuPopover` minus the OpenOverlay: flattens submenus into indented
    /// sections and sizes/places the popover inside the view.
    fn new(cx: &Ui, items: &[MenuItemSpec], on_pick: IdCallback, x: f32, y: f32) -> Self {
        fn flatten(list: &[MenuItemSpec], indent: i32, rows: &mut Vec<MenuRow>) {
            for it in list {
                let key_label: Arc<str> = if it.key.is_empty() { Arc::from("") } else { Arc::from(combo_label(&it.key)) };
                let section = !it.items.is_empty();
                rows.push(MenuRow { item: it.clone(), indent, section, key_label });
                if section {
                    flatten(&it.items, indent + 1, rows);
                }
            }
        }
        let mut rows = Vec::new();
        flatten(items, 0, &mut rows);
        let gutter = if rows.iter().any(|r| r.item.checked) { 14.0 } else { 0.0 };
        let mut w = 160.0f32;
        let mut h = MB_PAD * 2.0;
        for r in &rows {
            if r.item.sep {
                h += MB_SEP_H;
                continue;
            }
            h += mb_row_h();
            let label = cx.measure(&BAR_FONT, &r.item.title).width.ceil() + (r.indent * 12) as f32 + gutter;
            let key = if r.item.key.is_empty() { 0.0 } else { cx.measure(&BAR_FONT, &r.key_label).width.ceil() + 24.0 };
            w = w.max(label + key + 44.0);
        }
        w = w.min(360.0);
        let px = x.min(cx.view_w() - w - 8.0).max(8.0);
        let py = y.min(cx.view_h() - h - 8.0).max(8.0);
        MenuPopover { rows, on_pick, hover_row: -1, gutter, bounds: Rect::new(px, py, w, h) }
    }

    fn row_at(&self, b: Rect, abs_y: f32) -> i32 {
        let mut y = b.y + MB_PAD;
        for (i, r) in self.rows.iter().enumerate() {
            let h = if r.item.sep { MB_SEP_H } else { mb_row_h() };
            if abs_y >= y && abs_y < y + h {
                return if r.item.sep { -1 } else { i as i32 };
            }
            y += h;
        }
        -1
    }
}

impl Widget for MenuPopover {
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
        let rh = mb_row_h();
        let mut y = b.y + MB_PAD;
        for (i, r) in self.rows.iter().enumerate() {
            let it = &r.item;
            if it.sep {
                dl.fill(Rect::new(b.x + 8.0, y + MB_SEP_H / 2.0, b.w - 16.0, mx.border_width), color(T::EdgeSoft), Default::default());
                y += MB_SEP_H;
                continue;
            }
            let x = b.x + 14.0 + self.gutter + (r.indent * 12) as f32;
            if r.section {
                let mm = cx.measure(&SECTION_FONT, &it.title);
                dl.text(it.title.clone(), x, y + (rh - (mm.ascent + mm.descent)) / 2.0, SECTION_FONT.clone(), color(T::InkFaint));
                y += rh;
                continue;
            }
            if i as i32 == self.hover_row {
                dl.fill(Rect::new(b.x + 4.0, y, b.w - 8.0, rh), color(T::Accent).with_alpha(0.25), corner_radius(mx.radius_control));
            }
            let (mut ink, mut key_ink) = (color(T::Ink), color(T::InkFaint));
            if it.disabled {
                ink = color(T::InkFaint);
                key_ink = key_ink.with_alpha(0.5);
            }
            if it.checked {
                paint_check(dl, b.x + 14.0 + 4.0, y + rh / 2.0, ink);
            }
            let mm = cx.measure(&BAR_FONT, &it.title);
            dl.text(it.title.clone(), x, y + (rh - (mm.ascent + mm.descent)) / 2.0, BAR_FONT.clone(), ink);
            if !it.key.is_empty() {
                let km = cx.measure(&BAR_FONT, &r.key_label);
                dl.text(r.key_label.clone(), b.x + b.w - 14.0 - km.width, y + (rh - (km.ascent + km.descent)) / 2.0, BAR_FONT.clone(), key_ink);
            }
            y += rh;
        }
    }

    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, _x: f32, y: f32, _detail: i32) {
        let i = self.row_at(cx.bounds(id), y);
        if i < 0 {
            return;
        }
        let r = &self.rows[i as usize];
        if r.section || r.item.id == 0 || r.item.disabled {
            return;
        }
        let item = r.item.id;
        cx.dismiss_overlay();
        cx.widget_sound(id, "select");
        cx.hide_menubar();
        (self.on_pick.clone())(cx, item);
    }

    fn on_pointer_hover(&mut self, cx: &mut Ui, id: WidgetId, _x: f32, y: f32) {
        let mut i = self.row_at(cx.bounds(id), y);
        if i >= 0 {
            let r = &self.rows[i as usize];
            if r.section || r.item.disabled {
                i = -1;
            }
        }
        if i != self.hover_row {
            self.hover_row = i;
            cx.invalidate_widget(id);
        }
    }
}

/// Go `CanonicalMenuCombo`: "" when the spec is invalid.
pub fn canonical_menu_combo(spec: &str) -> String {
    caution_wire::menu_combo(spec).unwrap_or_default()
}

/// Go `ComboLabel`: "shift+cmd+k" → "Shift+Cmd+K"; invalid specs are shown verbatim.
pub fn combo_label(spec: &str) -> String {
    let canonical = canonical_menu_combo(spec);
    if canonical.is_empty() {
        return spec.to_string();
    }
    let mut key = canonical.as_str();
    let mut set = [false; 4]; // cmd, ctrl, alt, shift
    for (i, m) in ["cmd", "ctrl", "alt", "shift"].iter().enumerate() {
        if let Some(rest) = key.strip_prefix(m).and_then(|r| r.strip_prefix('+')) {
            key = rest;
            set[i] = true;
        }
    }
    let mut out = String::new();
    for (i, label) in [(1, "Ctrl"), (2, "Alt"), (3, "Shift"), (0, "Cmd")] {
        if set[i] {
            out.push_str(label);
            out.push('+');
        }
    }
    let mut cs = key.chars();
    if let Some(first) = cs.next() {
        out.extend(first.to_uppercase());
        out.push_str(cs.as_str());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menubar_h;
    use crate::testutil::{fake_ui, want_bounds};
    use crate::widgets::Panel;
    use crate::Key;
    use std::cell::RefCell;
    use std::rc::Rc;

    type Picked = Rc<RefCell<Vec<i32>>>;

    fn it(id: i32, title: &str, key: &str) -> MenuItemSpec {
        MenuItemSpec { id, title: title.into(), key: key.into(), ..Default::default() }
    }

    /// Go `demoMenus`.
    fn demo_menus(picked: &Picked) -> (Vec<MenuSpec>, IdCallback) {
        let menus = vec![
            MenuSpec {
                title: "Rows".into(),
                items: vec![
                    it(1, "Add Row", "n"),
                    MenuItemSpec { sep: true, ..Default::default() },
                    it(2, "Clear Rows…", "shift+cmd+k"),
                    MenuItemSpec { title: "Presets".into(), items: vec![it(3, "Ten", ""), it(4, "Hundred", "ctrl+opt+h")], ..Default::default() },
                ],
            },
            MenuSpec { title: "Theme".into(), items: vec![it(5, "Midnight", "")] },
        ];
        let p = picked.clone();
        (menus, Rc::new(move |_, id| p.borrow_mut().push(id)))
    }

    fn frame(u: &mut Ui) {
        u.build_frame(800.0, 600.0);
    }

    fn setup() -> (Ui, WidgetId, Picked) {
        let mut u = fake_ui();
        let root = u.create(Panel::new());
        u.set_root(root);
        let picked: Picked = Rc::default();
        let (menus, pick) = demo_menus(&picked);
        u.set_menubar(menus, pick);
        frame(&mut u);
        (u, root, picked)
    }

    fn popover(u: &Ui) -> Rect {
        let ov = u.overlay.expect("an open dropdown");
        assert!(u.is::<MenuPopover>(ov), "overlay is not a MenuPopover");
        u.bounds(ov)
    }

    fn click(u: &mut Ui, x: f32, y: f32) {
        u.pointer_down(x, y);
        u.pointer_up(x, y);
    }

    // menubar_test.go TestMenuCombo
    #[test]
    fn menu_combo() {
        for (spec, canonical, label) in [
            ("n", "cmd+n", "Cmd+N"),
            ("shift+cmd+k", "cmd+shift+k", "Shift+Cmd+K"),
            ("cmd+shift+k", "cmd+shift+k", "Shift+Cmd+K"),
            ("ctrl+opt+t", "ctrl+alt+t", "Ctrl+Alt+T"),
            ("alt+enter", "alt+enter", "Alt+Enter"),
        ] {
            assert_eq!(canonical_menu_combo(spec), canonical, "{spec}");
            assert_eq!(combo_label(spec), label, "{spec}");
        }
    }

    // TestMenubarHeight
    #[test]
    fn menubar_height() {
        let (mut u, root, picked) = setup();
        want_bounds(&u, root, 0.0, menubar_h(), 800.0, 600.0 - menubar_h());
        want_bounds(&u, u.menubar.unwrap(), 0.0, 0.0, 800.0, menubar_h());
        let (_, pick) = demo_menus(&picked);
        u.set_menubar(vec![], pick);
        frame(&mut u);
        assert!(u.menubar.is_none(), "empty spec must clear the bar");
        want_bounds(&u, root, 0.0, 0.0, 800.0, 600.0);
    }

    // TestMenubarClick
    #[test]
    fn menubar_click() {
        let (mut u, _, picked) = setup();
        click(&mut u, 20.0, 13.0);
        let pop = popover(&u);
        click(&mut u, pop.x + 20.0, pop.y + MB_PAD + 13.0);
        assert_eq!(*picked.borrow(), vec![1]);
        assert!(u.overlay.is_none(), "a pick must close the dropdown");
        frame(&mut u);
        let mb = u.menubar.unwrap();
        assert_eq!(u.downcast::<MenuBar>(mb).unwrap().open_idx, -1);
    }

    // TestMenubarSections
    #[test]
    fn menubar_sections() {
        let (mut u, _, picked) = setup();
        u.pointer_down(20.0, 13.0);
        let pop = popover(&u);
        let mut y = pop.y + MB_PAD + 26.0 + 9.0 + 26.0 + 13.0;
        u.pointer_down(pop.x + 20.0, y);
        assert!(picked.borrow().is_empty(), "section header must be inert");
        assert!(u.overlay.is_some(), "clicking a section header must not close the menu");
        y += 26.0;
        u.pointer_down(pop.x + 30.0, y);
        assert_eq!(*picked.borrow(), vec![3]);
    }

    // TestMenubarKeys
    #[test]
    fn menubar_keys() {
        let (mut u, _, picked) = setup();
        assert!(u.key_down(&Key { name: "n".into(), meta: true, ..Default::default() }), "Cmd+N must be consumed");
        assert!(u.key_down(&Key { name: "k".into(), meta: true, shift: true, ..Default::default() }), "Shift+Cmd+K");
        assert!(u.key_down(&Key { name: "h".into(), ctrl: true, alt: true, ..Default::default() }), "Ctrl+Alt+H");
        assert!(!u.key_down(&Key { name: "z".into(), meta: true, ..Default::default() }), "unbound chord consumed");
        assert_eq!(*picked.borrow(), vec![1, 2, 4]);
    }

    // TestMenubarPerform
    #[test]
    fn menubar_perform() {
        let (mut u, _, picked) = setup();
        let mb = u.menubar.unwrap();
        assert!(u.with_widget(mb, |w, cx| w.menu_perform(cx, mb, 3)).unwrap(), "Perform(3) must find the nested item");
        assert!(!u.with_widget(mb, |w, cx| w.menu_perform(cx, mb, 99)).unwrap(), "Perform(99) must report unknown ids");
        assert_eq!(*picked.borrow(), vec![3]);
        assert_eq!(u.downcast::<MenuBar>(mb).unwrap().combos().len(), 3);
    }

    // TestMenubarDisabled
    #[test]
    fn menubar_disabled() {
        let mut u = fake_ui();
        let root = u.create(Panel::new());
        u.set_root(root);
        let picked: Picked = Rc::default();
        let (mut menus, pick) = demo_menus(&picked);
        menus[0].items[0].disabled = true;
        u.set_menubar(menus, pick);
        frame(&mut u);
        u.pointer_down(20.0, 13.0);
        let pop = popover(&u);
        u.pointer_down(pop.x + 20.0, pop.y + MB_PAD + 13.0);
        u.close_overlay();
        u.key_down(&Key { name: "n".into(), meta: true, ..Default::default() });
        let mb = u.menubar.unwrap();
        let performed = u.with_widget(mb, |w, cx| w.menu_perform(cx, mb, 1)).unwrap();
        assert!(picked.borrow().is_empty() && !performed, "disabled item picked {:?}", picked.borrow());
    }

    /// Go `hiddenBar`.
    fn hidden_bar() -> (Ui, WidgetId, Picked) {
        let mut u = fake_ui();
        let root = u.create(Panel::new());
        u.set_root(root);
        u.menu_auto_hide = true;
        let picked: Picked = Rc::default();
        let (menus, pick) = demo_menus(&picked);
        u.set_menubar(menus, pick);
        frame(&mut u);
        want_bounds(&u, root, 0.0, 0.0, 800.0, 600.0);
        (u, root, picked)
    }

    // TestAutoHide
    #[test]
    fn auto_hide() {
        let (mut u, root, picked) = hidden_bar();
        u.toggle_menubar();
        frame(&mut u);
        want_bounds(&u, root, 0.0, menubar_h(), 800.0, 600.0 - menubar_h());
        click(&mut u, 20.0, 13.0);
        let pop = popover(&u);
        click(&mut u, pop.x + 20.0, pop.y + MB_PAD + 13.0);
        assert!(picked.borrow().len() == 1 && u.bar().is_none(), "a pick must hide the bar");
        u.toggle_menubar();
        u.toggle_menubar();
        assert!(u.bar().is_none(), "a second alt must hide the bar");
    }

    // TestAutoHideEsc
    #[test]
    fn auto_hide_esc() {
        let (mut u, _, _) = hidden_bar();
        u.toggle_menubar();
        frame(&mut u);
        click(&mut u, 20.0, 13.0);
        u.key_down(&Key::named("Escape"));
        assert!(u.bar().is_none() && u.overlay.is_none(), "escape must close the menu and hide the bar");
    }

    // TestAutoHideClick
    #[test]
    fn auto_hide_click() {
        let (mut u, _, picked) = hidden_bar();
        u.toggle_menubar();
        frame(&mut u);
        click(&mut u, 400.0, 300.0);
        assert!(u.bar().is_none(), "a click elsewhere must hide the bar");
        u.toggle_menubar();
        frame(&mut u);
        click(&mut u, 20.0, 13.0);
        click(&mut u, 700.0, 500.0);
        assert!(
            u.bar().is_none() && u.overlay.is_none() && picked.borrow().is_empty(),
            "a click outside an open menu must close it and hide the bar"
        );
    }

    // TestAutoHideKeys
    #[test]
    fn auto_hide_keys() {
        let (mut u, _, picked) = hidden_bar();
        u.key_down(&Key { name: "h".into(), ctrl: true, alt: true, ..Default::default() });
        assert_eq!(*picked.borrow(), vec![4], "shortcuts must work while hidden");
    }

    #[test]
    fn popover_layout_and_reuse() {
        let (mut u, _, _) = setup();
        let nodes = u.node_count();
        click(&mut u, 20.0, 13.0);
        let pop = popover(&u);
        // pad 2×6 + 5 rows × 28 + one 9px separator
        assert_eq!(pop.h, 12.0 + 5.0 * 28.0 + 9.0);
        // hovering across titles swaps popovers without growing the arena
        let theme_x = 10.0 + (4.0 * 7.0 + 20.0) + 5.0;
        u.pointer_move(theme_x, 13.0);
        u.pointer_move(20.0, 13.0);
        u.pointer_move(theme_x, 13.0);
        assert_eq!(u.node_count(), nodes + 1);
    }
}

// windowdrag_test.go (assigned to ui-overlay): window dragging and aux buttons.
#[cfg(test)]
mod windowdrag_tests {
    use crate::testutil::{fake_ui, layout};
    use crate::widgets::{Button, Label, Panel};
    use caution_gfx::{Font, FontOpts, Rect};
    use std::cell::RefCell;
    use std::rc::Rc;

    // TestWindowDrag
    #[test]
    fn window_drag() {
        let mut u = fake_ui();
        let root = u.create(Panel::new());
        u.set_bounds(root, Rect::new(0.0, 0.0, 400.0, 300.0));
        let bar = u.create(Panel::new());
        u.set_bounds(bar, Rect::new(0.0, 0.0, 400.0, 40.0));
        u.core_mut(bar).unwrap().window_drag = true;
        let title = u.create(Label::new("my app", Font::new(13.0, FontOpts::default()), None));
        u.set_bounds(title, Rect::new(100.0, 10.0, 80.0, 20.0));
        u.add(bar, title);
        let btn = u.create(Button::new("menu"));
        u.set_bounds(btn, Rect::new(340.0, 8.0, 50.0, 24.0));
        u.add(bar, btn);
        u.add(root, bar);
        let body = u.create(Panel::new());
        u.set_bounds(body, Rect::new(0.0, 40.0, 400.0, 260.0));
        u.add(root, body);
        u.root = Some(root);

        assert!(u.window_drag_at(20.0, 20.0), "bare press on the marked bar must drag");
        assert!(u.window_drag_at(120.0, 20.0), "press on a non-interactive label inside the bar must drag through");
        assert!(!u.window_drag_at(350.0, 20.0), "press on a button inside the bar must NOT drag");
        assert!(!u.window_drag_at(200.0, 150.0), "press outside any marked region must not drag");
        let ov = u.create(Panel::new());
        u.overlay = Some(ov);
        assert!(!u.window_drag_at(20.0, 20.0), "an open overlay must suspend window dragging");
    }

    // TestAuxUpstream
    #[test]
    fn aux_upstream() {
        let mut u = fake_ui();
        let root = u.create(Panel::new());
        let b = u.create(Button::new("under the pointer"));
        u.add(root, b);
        u.set_root(root);
        layout(&mut u, root, 200.0, 100.0);
        let got = Rc::new(RefCell::new(vec![]));
        let g = got.clone();
        u.on_aux = Some(Rc::new(move |_, b| g.borrow_mut().push(b)));
        u.aux_down(4);
        u.aux_down(5);
        assert_eq!(*got.borrow(), vec![4, 5]);
    }

    // TestAuxPopover
    #[test]
    fn aux_popover() {
        let mut u = fake_ui();
        let root = u.create(Panel::new());
        u.set_root(root);
        let ov = u.create(Panel::new());
        u.overlay = Some(ov);
        let fired = Rc::new(RefCell::new(0));
        let f = fired.clone();
        u.on_aux = Some(Rc::new(move |_, _| *f.borrow_mut() += 1));
        u.aux_down(4);
        assert!(u.overlay.is_none(), "an aux press left the popover open");
        assert_eq!(*fired.borrow(), 0, "the press that closed the popover also navigated");
        u.aux_down(4);
        assert_eq!(*fired.borrow(), 1);
    }
}
