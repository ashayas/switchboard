//! Port of terminal/ui/dialog.go: a modal card centred over a dimmed backdrop.
//! The card grows to fit children anchored to its top and bottom; clicking the
//! backdrop (or Escape, via `dialog_dismiss`) calls `on_dismiss`.

use std::sync::{Arc, LazyLock};

use caution_gfx::{corner_radius, DisplayList, Font, FontOpts, Rect, RectOpts, BLACK};

use crate::theme::{color, T};
use crate::{contains, metrics, Callback, Ui, Widget, WidgetId};

static DIALOG_TITLE_FONT: LazyLock<Font> = LazyLock::new(|| Font::new(15.0, FontOpts { weight: 600, ..Default::default() }));

fn dialog_title_h() -> f32 {
    metrics().dialog_title_h
}

const DIALOG_BODY_GAP: f32 = 12.0;

pub struct Dialog {
    pub title: Arc<str>,
    pub card_w: f32,
    pub card_h: f32,
    pub on_dismiss: Option<Callback>,
    fit_h: f32,
}

impl Default for Dialog {
    fn default() -> Self {
        Self::new()
    }
}

impl Dialog {
    pub fn new() -> Self {
        Dialog { title: Arc::from(""), card_w: 420.0, card_h: 200.0, on_dismiss: None, fit_h: 0.0 }
    }

    pub(crate) fn card_rect(&self, b: Rect) -> Rect {
        let h = self.card_h.max(self.fit_h);
        Rect::new(b.x + (b.w - self.card_w) / 2.0, b.y + (b.h - h) / 2.0, self.card_w, h)
    }

    fn title_h(&self) -> f32 {
        if self.title.is_empty() {
            0.0
        } else {
            dialog_title_h()
        }
    }

    /// Height the card needs for kids anchored to its top and bottom (Go `contentH`).
    fn content_h(&self, cx: &mut Ui, id: WidgetId) -> f32 {
        let (mut top, mut bottom) = (0.0f32, 0.0f32);
        for i in 0..cx.kid_count(id) {
            let Some(k) = cx.kid(id, i) else { continue };
            let Some((a, explicit_h)) = cx.core(k).and_then(|c| c.anchors.map(|a| (a, c.height))) else { continue };
            if a.top.is_none() == a.bottom.is_none() {
                continue;
            }
            let sz = cx.size_of(k);
            let (mut w, mut h) = (sz.w, sz.h);
            match (a.left, a.right) {
                (Some(l), Some(r)) => w = self.card_w - l - r,
                (Some(l), None) => w = w.min(self.card_w - l),
                (None, Some(r)) => w = w.min(self.card_w - r),
                (None, None) => {}
            }
            if explicit_h.is_none() {
                if let Some(hh) = cx.height_for_width(k, w.max(0.0)) {
                    h = hh;
                }
            }
            match (a.top, a.bottom) {
                (Some(t), _) => top = top.max(t + h),
                (None, Some(b)) => bottom = bottom.max(b + h),
                _ => {}
            }
        }
        if top == 0.0 || bottom == 0.0 {
            return 0.0;
        }
        self.title_h() + top + DIALOG_BODY_GAP + bottom
    }
}

impl Widget for Dialog {
    fn layout_children(&mut self, cx: &mut Ui, id: WidgetId) {
        let b = cx.bounds(id);
        self.fit_h = self.content_h(cx, id).min(b.h - 2.0 * DIALOG_BODY_GAP);
        let card = self.card_rect(b);
        let th = self.title_h();
        cx.layout_into(id, Rect::new(card.x, card.y + th, card.w, card.h - th));
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let mx = metrics();
        let b = cx.bounds(id);
        dl.fill(b, BLACK.with_alpha(0.45), Default::default());
        let card = self.card_rect(b);
        dl.shadow(card, BLACK.with_alpha(0.5), 40.0, corner_radius(mx.radius_panel), 0.0, 18.0);
        dl.rect(
            card,
            color(T::Panel),
            RectOpts { radius: corner_radius(mx.radius_panel), border_width: mx.border_width, border_color: Some(color(T::Edge)) },
        );
        if self.title.is_empty() {
            return;
        }
        let th = dialog_title_h();
        let m = cx.measure(&DIALOG_TITLE_FONT, &self.title);
        dl.text(self.title.clone(), card.x + 20.0, card.y + (th - (m.ascent + m.descent)) / 2.0, DIALOG_TITLE_FONT.clone(), color(T::Ink));
        let hair = mx.border_width;
        dl.fill(Rect::new(card.x, card.y + th - hair, card.w, hair), color(T::Edge), Default::default());
    }

    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }

    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32, _detail: i32) {
        if contains(self.card_rect(cx.bounds(id)), x, y) {
            return;
        }
        if let Some(f) = self.on_dismiss.clone() {
            cx.widget_sound(id, "close");
            f(cx);
        }
    }

    fn is_dialog(&self) -> bool {
        true
    }

    fn dialog_dismiss(&mut self, cx: &mut Ui, id: WidgetId) -> bool {
        let Some(f) = self.on_dismiss.clone() else { return false };
        cx.widget_sound(id, "close");
        f(cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{fake_ui, real_ui};
    use crate::widgets::Panel;
    use crate::Anchors;
    use std::cell::Cell;
    use std::rc::Rc;

    // dialogtitle_test.go TestUntitledDialog
    #[test]
    fn untitled_dialog() {
        let mut u = real_ui();
        let root = u.create(Panel::new());
        let d = u.create(Dialog::new());
        let kid = u.create(Panel::new());
        u.core_mut(kid).unwrap().frame = Some(Rect::new(0.0, 0.0, 10.0, 10.0));
        u.add(d, kid);
        u.add(root, d);
        u.set_root(root);
        u.build_frame(800.0, 600.0);
        let card = u.downcast::<Dialog>(d).unwrap().card_rect(u.bounds(d));
        assert_eq!(u.bounds(kid).y, card.y, "child starts at the card's top");
    }

    #[test]
    fn fits_anchored_content() {
        let mut u = fake_ui();
        let mut dlg = Dialog::new();
        dlg.title = "Rename".into();
        let d = u.create(dlg);
        let body = u.create(Panel::new());
        {
            let c = u.core_mut(body).unwrap();
            c.anchors = Some(Anchors { left: Some(20.0), right: Some(20.0), top: Some(16.0), ..Default::default() });
            c.height = Some(300.0);
        }
        let buttons = u.create(Panel::new());
        {
            let c = u.core_mut(buttons).unwrap();
            c.anchors = Some(Anchors { right: Some(20.0), bottom: Some(16.0), ..Default::default() });
            c.height = Some(32.0);
            c.width = Some(80.0);
        }
        u.add(d, body);
        u.add(d, buttons);
        u.set_bounds(d, Rect::new(0.0, 0.0, 800.0, 600.0));
        u.with_widget(d, |w, cx| w.layout_children(cx, d));
        let card = u.downcast::<Dialog>(d).unwrap().card_rect(u.bounds(d));
        assert_eq!(card.h, 48.0 + 16.0 + 300.0 + 12.0 + 16.0 + 32.0);
        assert_eq!(card.x, 190.0);
        assert_eq!(u.bounds(body).y, card.y + 48.0 + 16.0);
    }

    #[test]
    fn backdrop_click_and_escape_dismiss() {
        let mut u = fake_ui();
        let n = Rc::new(Cell::new(0));
        let n2 = n.clone();
        let mut dlg = Dialog::new();
        dlg.on_dismiss = Some(Rc::new(move |_| n2.set(n2.get() + 1)));
        let d = u.create(dlg);
        u.set_bounds(d, Rect::new(0.0, 0.0, 800.0, 600.0));
        u.with_widget(d, |w, cx| {
            w.on_pointer_down(cx, d, 400.0, 300.0, 1); // inside the card
            w.on_pointer_down(cx, d, 10.0, 10.0, 1); // backdrop
            assert!(w.dialog_dismiss(cx, d));
        });
        assert_eq!(n.get(), 2);
    }

    #[test]
    fn paints_title_bar() {
        let mut u = fake_ui();
        let mut dlg = Dialog::new();
        dlg.title = "Settings".into();
        let d = u.create(dlg);
        u.set_bounds(d, Rect::new(0.0, 0.0, 800.0, 600.0));
        let mut dl = DisplayList::new();
        u.with_widget(d, |w, cx| w.paint_self(cx, d, &mut dl));
        // backdrop, shadow, card, title, hairline
        assert_eq!(dl.cmds.len(), 5);
        assert_eq!(&*dl.cmds[3].text, "Settings");
        assert_eq!(dl.cmds[3].x, 190.0 + 20.0);
        assert_eq!(dl.cmds[1].blur, 40.0);
    }

    // default_test.go TestDialogEnter
    #[test]
    fn dialog_enter_default_button() {
        use crate::glass::Glass;
        use crate::widgets::Button;
        use crate::Key;

        let mut u = fake_ui();
        let inner = u.create(Panel::new());
        u.set_bounds(inner, Rect::new(0.0, 0.0, 400.0, 300.0));
        let g = u.create(Glass::new());
        u.set_bounds(g, Rect::new(0.0, 0.0, 400.0, 300.0));
        u.add(inner, g);

        let d = u.create(Dialog::new());
        let b = u.create(Button::new("Answer"));
        u.add(d, inner);
        u.add(d, b);
        u.root = Some(d);

        let picks = Rc::new(Cell::new(0));
        let presses = Rc::new(Cell::new(0));
        {
            let p = picks.clone();
            u.downcast_mut::<Glass>(g).unwrap().on_pick = Some(Rc::new(move |_, _, _, _| p.set(p.get() + 1)));
        }
        {
            let pr = presses.clone();
            u.downcast_mut::<Button>(b).unwrap().on_click = Some(Rc::new(move |_| pr.set(pr.get() + 1)));
        }

        u.set_focus(Some(g), true);
        u.key_down(&Key::named("Enter"));
        u.downcast_mut::<Button>(b).unwrap().default = true;
        u.key_down(&Key::named("Enter"));
        u.key_down(&Key::named(" "));
        assert_eq!((picks.get(), presses.get()), (2, 1), "Enter hits default button when set; Space still activates focused glass");
    }
}
