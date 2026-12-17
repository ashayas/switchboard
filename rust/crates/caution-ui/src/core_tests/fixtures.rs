use std::rc::Rc;

use caution_gfx::{self as gfx, DisplayList};

use crate::theme::{self, T};
use crate::ui::Ui;
use crate::widget::{Anchors, Core, Size, Widget, WidgetId};

pub fn f(v: f32) -> Option<f32> {
    Some(v)
}

#[allow(dead_code)]
pub fn fill() -> Option<Anchors> {
    Some(Anchors::fill(0.0))
}

/// Panel stand-in: paints its background.
#[derive(Default)]
pub struct TPanel;
impl Widget for TPanel {
    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        dl.fill(cx.bounds(id), theme::color(T::Panel), gfx::corner_radius(0.0));
    }
}

/// Label stand-in: one line of text, size from `measure`.
pub struct TLabel {
    pub text: String,
}
impl Widget for TLabel {
    fn intrinsic_size(&mut self, cx: &mut Ui, id: WidgetId) -> Size {
        let _ = id;
        let r = cx.measure(&gfx::new_font(13.0, Default::default()), &self.text);
        Size::new(r.width.ceil(), (r.ascent + r.descent).ceil())
    }
    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let b = cx.bounds(id);
        dl.text(self.text.as_str(), b.x, b.y, gfx::new_font(13.0, Default::default()), theme::color(T::Ink));
    }
}

/// Button stand-in.
pub struct TButton {
    pub default: bool,
}
impl Widget for TButton {
    fn intrinsic_size(&mut self, _cx: &mut Ui, _id: WidgetId) -> Size {
        Size::new(60.0, 32.0)
    }
    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        dl.fill(cx.bounds(id), theme::color(T::Control), gfx::corner_radius(6.0));
    }
    fn is_button(&self) -> bool {
        true
    }
    fn is_default_button(&self) -> bool {
        self.default
    }
}

/// Dialog stand-in (focus scope + Escape).
#[derive(Default)]
pub struct TDialog;
impl Widget for TDialog {
    fn is_dialog(&self) -> bool {
        true
    }
}

pub fn panel(u: &mut Ui) -> WidgetId {
    u.create(TPanel)
}
pub fn panel_with(u: &mut Ui, core: Core) -> WidgetId {
    u.create_with(TPanel, core)
}
pub fn label(u: &mut Ui, s: &str) -> WidgetId {
    u.create(TLabel { text: s.into() })
}
pub fn button(u: &mut Ui) -> WidgetId {
    let on_click: crate::widget::Callback = Rc::new(|_| {});
    u.create_with(TButton { default: false }, Core { on_click: Some(on_click), ..Default::default() })
}
