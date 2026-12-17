//! Dismiss-on-input veils, ported from terminal/ui/veil.go.
use crate::ui::Ui;
use crate::widget::{Callback, Widget, WidgetId};
use caution_gfx::DisplayList;
use std::time::Duration;
pub const VEIL_OUT: Duration = Duration::from_millis(150);
#[derive(Default)]
pub struct Veil {
    pub on_dismiss: Option<Callback>,
}
impl Veil {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn dismiss(&mut self, cx: &mut Ui, id: WidgetId) {
        cx.start_fade_out(id, VEIL_OUT);
        if let Some(f) = self.on_dismiss.clone() {
            f(cx);
        }
    }
}
impl Widget for Veil {
    fn is_veil(&self) -> bool {
        true
    }
    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, _: &mut DisplayList) {
        if !cx.veils.contains(&id) {
            cx.veils.push(id);
        }
    }
}
/// Ui's input gate calls this without taking the widget out of the arena.
pub(crate) fn dismiss(cx: &mut Ui, id: WidgetId) {
    cx.start_fade_out(id, VEIL_OUT);
    let cb = cx.downcast::<Veil>(id).and_then(|v| v.on_dismiss.clone());
    if let Some(f) = cb {
        f(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widget::Plain;
    use std::{cell::Cell, rc::Rc};
    #[test]
    fn registration_input_and_once_only_dismiss() {
        let mut cx = Ui::new();
        let root = cx.create(Plain);
        cx.set_root(root);
        let count = Rc::new(Cell::new(0));
        let out = count.clone();
        let v = cx.create(Veil {
            on_dismiss: Some(Rc::new(move |_| out.set(out.get() + 1))),
        });
        cx.add(root, v);
        let mut dl = DisplayList::new();
        cx.with::<Veil, _>(v, |w, cx| {
            w.paint_self(cx, v, &mut dl);
            w.paint_self(cx, v, &mut dl);
        });
        assert_eq!(cx.veils, vec![v]);
        assert!(cx.input());
        assert_eq!(count.get(), 1);
        assert!(cx.core(v).unwrap().fading_out());
        assert!(cx.input());
        assert_eq!(count.get(), 1);
        cx.core_mut(v).unwrap().fade_r = 0.;
        assert!(!cx.input());
    }
    #[test]
    fn detached_veils_do_not_intercept_and_input_runs_first() {
        let mut cx = Ui::new();
        let root = cx.create(Plain);
        cx.set_root(root);
        let v = cx.create(Veil::new());
        cx.veils.push(v);
        let count = Rc::new(Cell::new(0));
        let output = count.clone();
        cx.on_input = Some(Rc::new(move |_| output.set(output.get() + 1)));
        assert!(!cx.input());
        assert!(cx.veils.is_empty());
        assert_eq!(count.get(), 1);
        cx.input();
        assert_eq!(count.get(), 2);
    }
}
