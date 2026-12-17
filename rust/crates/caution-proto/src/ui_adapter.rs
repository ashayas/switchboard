//! Real caution-ui arena adapter. Concrete widgets plug in through WidgetFactory
//! while their modules land; no placeholder widget is silently substituted.
use crate::{
    builder::{Id, UiBuilder},
    decode::{self, Property},
};
use caution_ui::{Core, Ui, Widget, WidgetId};
use serde_json::{json, Value};
use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Duration};
#[derive(Clone, Debug)]
pub struct CallbackEvent {
    pub id: Id,
    pub event: String,
    pub args: Vec<Value>,
}
pub type Emit = Rc<dyn Fn(Vec<Value>)>;
/// Widget-specific half of the adapter. Implement against the concrete widget
/// modules, retaining dynamic color tokens rather than resolving them once.
pub trait WidgetFactory {
    fn construct(&mut self, kind: &str) -> Box<dyn Widget>;
    fn initial_core(&self, _kind: &str) -> Core {
        Core::default()
    }
    fn on_construct(
        &mut self,
        _ui: &mut Ui,
        _id: WidgetId,
        _kind: &str,
        _id_of: &Rc<RefCell<HashMap<WidgetId, Id>>>,
    ) {
    }
    fn owns_click(&self, _ui: &Ui, _id: WidgetId) -> bool {
        false
    }
    fn focused(&self, _ui: &Ui, _id: WidgetId) -> bool {
        false
    }
    fn set_prop(&mut self, ui: &mut Ui, id: WidgetId, name: &str, value: &Property);
    fn bind(&mut self, ui: &mut Ui, id: WidgetId, event: &str, emit: Option<Emit>);
    fn dragging(&self, ui: &Ui, id: WidgetId) -> bool;
    fn command(&mut self, ui: &mut Ui, id: WidgetId, cmd: &str, value: &str);
    fn rows(
        &mut self,
        ui: &mut Ui,
        id: WidgetId,
        start: i64,
        rows: &Value,
        meta: &Value,
        reset: bool,
    );
}
pub struct UiAdapter<W> {
    pub ui: Ui,
    pub widgets: W,
    pub by_id: HashMap<Id, WidgetId>,
    id_of: Rc<RefCell<HashMap<WidgetId, Id>>>,
    properties: HashMap<(Id, String), Property>,
    events: Rc<RefCell<Vec<CallbackEvent>>>,
}
impl<W: WidgetFactory> UiAdapter<W> {
    pub fn new(ui: Ui, widgets: W) -> Self {
        Self {
            ui,
            widgets,
            by_id: HashMap::new(),
            id_of: Rc::new(RefCell::new(HashMap::new())),
            properties: HashMap::new(),
            events: Rc::new(RefCell::new(vec![])),
        }
    }
    pub fn take_events(&self) -> Vec<CallbackEvent> {
        std::mem::take(&mut *self.events.borrow_mut())
    }
    pub fn wire_id(&self, widget: WidgetId) -> Option<Id> {
        self.id_of.borrow().get(&widget).copied()
    }
}
fn context(items: &[decode::ContextItem]) -> Vec<caution_ui::ContextItem> {
    items
        .iter()
        .map(|i| caution_ui::ContextItem {
            id: i.id as i32,
            title: i.title.clone(),
            sep: i.sep,
            checked: i.checked,
            disabled: i.disabled,
        })
        .collect()
}
impl<W: WidgetFactory> UiBuilder for UiAdapter<W> {
    fn construct(&mut self, id: Id, kind: &str) {
        let w = self.widgets.construct(kind);
        let core = self.widgets.initial_core(kind);
        let widget = self.ui.create_boxed(w, core);
        self.by_id.insert(id, widget);
        self.id_of.borrow_mut().insert(widget, id);
        self.widgets.on_construct(&mut self.ui, widget, kind, &self.id_of);
    }
    fn set_prop(&mut self, id: Id, name: &str, value: Property) {
        let Some(&widget) = self.by_id.get(&id) else {
            return;
        };
        self.properties.insert((id, name.into()), value.clone());
        match (name, &value) {
            ("disabled", Property::Bool(v)) => {
                self.ui.set_disabled(widget, *v);
                return;
            }
            ("fadeOut", Property::Integer(ms)) => {
                self.ui
                    .start_fade_out(widget, Duration::from_millis((*ms).max(0) as u64));
                return;
            }
            ("slideOut", Property::Integer(ms)) => {
                self.ui
                    .start_slide_out(widget, Duration::from_millis((*ms).max(0) as u64));
                return;
            }
            _ => {}
        }
        let Some(c) = self.ui.core_mut(widget) else {
            return;
        };
        match (name, &value) {
            ("frame", Property::Frame(v)) => {
                c.frame = v.map(|v| caution_gfx::r(v[0], v[1], v[2], v[3]))
            }
            ("anchors", Property::Anchors(v)) => {
                c.anchors = v.as_ref().map(|v| caution_ui::Anchors {
                    left: v.left,
                    right: v.right,
                    top: v.top,
                    bottom: v.bottom,
                    center_x: v.center_x,
                    center_y: v.center_y,
                })
            }
            ("dock", Property::Text(v)) => c.dock = caution_ui::DockSide::parse(v),
            ("stack", Property::Stack(v)) => {
                c.stack_size = match v {
                    decode::StackSize::Content => caution_ui::StackSize::default(),
                    decode::StackSize::Fixed(px) => caution_ui::StackSize {
                        kind: caution_ui::SizeKind::Fixed,
                        px: *px,
                        weight: 0.,
                    },
                    decode::StackSize::Fill(weight) => caution_ui::StackSize {
                        kind: caution_ui::SizeKind::Fill,
                        px: 0.,
                        weight: *weight,
                    },
                }
            }
            ("effect", Property::Effect(v)) => {
                c.effect = v.as_ref().map(|v| caution_ui::Effect {
                    frag: v.frag.as_str().into(),
                    uniforms: v
                        .uniforms
                        .iter()
                        .map(|(k, v)| (k.as_str().into(), *v))
                        .collect(),
                    animate: v.animate,
                })
            }
            ("span", Property::Integer(v)) => c.grid_span = *v as i32,
            ("width", Property::OptionalNumber(v)) => c.width = *v,
            ("height", Property::OptionalNumber(v)) => c.height = *v,
            ("clips", Property::Bool(v)) => c.clips = *v,
            ("noFade", Property::Bool(v)) => c.no_fade = *v,
            ("windowDrag", Property::Bool(v)) => c.window_drag = *v,
            ("fadeIn", Property::Integer(v)) => {
                c.fade_in = Duration::from_millis((*v).max(0) as u64)
            }
            ("slideIn", Property::Integer(v)) => {
                c.slide_in = Duration::from_millis((*v).max(0) as u64)
            }
            ("tip", Property::Text(v)) => c.tip = v.clone(),
            ("mouseCursor", Property::Text(v)) => c.mouse_cursor = v.clone(),
            ("sound", Property::Text(v)) => c.sound_token = v.clone(),
            ("context", Property::Context(v)) => c.context_items = context(v),
            ("popMenu", Property::Context(v)) => c.pop_menu_items = context(v),
            ("selectionContext", Property::Context(v)) => c.selection_items = context(v),
            _ => self.widgets.set_prop(&mut self.ui, widget, name, &value),
        }
    }
    fn property(&self, id: Id, name: &str) -> Option<Property> {
        self.properties.get(&(id, name.into())).cloned()
    }
    fn bind(&mut self, id: Id, event: &str, enabled: bool) {
        let Some(&widget) = self.by_id.get(&id) else {
            return;
        };
        let queue = self.events.clone();
        let event_name = event.to_string();
        let emit: Emit = Rc::new(move |args| {
            queue.borrow_mut().push(CallbackEvent {
                id,
                event: event_name.clone(),
                args,
            })
        });
        match event {
            "click" => {
                if !self.widgets.owns_click(&self.ui, widget) {
                    self.ui.core_mut(widget).unwrap().on_click = enabled.then(|| {
                        let emit = emit.clone();
                        Rc::new(move |_: &mut Ui| emit(vec![])) as caution_ui::Callback
                    });
                }
            }
            "context" => {
                self.ui.core_mut(widget).unwrap().on_context_pick = enabled.then(|| {
                    let emit = emit.clone();
                    Rc::new(move |_: &mut Ui, item| emit(vec![json!(item)]))
                        as caution_ui::IdCallback
                })
            }
            "pop-menu" => {
                self.ui.core_mut(widget).unwrap().on_pop_menu_pick = enabled.then(|| {
                    let emit = emit.clone();
                    Rc::new(move |_: &mut Ui, item| emit(vec![json!(item)]))
                        as caution_ui::IdCallback
                })
            }
            "selection-context" => {
                self.ui.core_mut(widget).unwrap().on_selection_pick = enabled.then(|| {
                    let emit = emit.clone();
                    Rc::new(move |_: &mut Ui, item, start, end| {
                        emit(vec![json!(item), json!(start), json!(end)])
                    }) as caution_ui::SelectionCallback
                })
            }
            _ => {}
        }
        // Buttons own their click callback separately from Core.on_click.
        self.widgets
            .bind(&mut self.ui, widget, event, enabled.then_some(emit));
    }
    fn insert(&mut self, parent: Id, child: Id, index: usize) {
        if let (Some(&p), Some(&c)) = (self.by_id.get(&parent), self.by_id.get(&child)) {
            self.ui.insert_kid(p, c, index);
        }
    }
    fn remove(&mut self, id: Id) {
        if let Some(w) = self.by_id.remove(&id) {
            let mut pruned = Vec::new();
            self.ui.for_each_in_subtree(w, &mut |sub| {
                if let Some(nid) = self.id_of.borrow_mut().remove(&sub) {
                    pruned.push((nid, sub));
                }
            });
            for (nid, sub) in pruned {
                if self.by_id.get(&nid) == Some(&sub) {
                    self.by_id.remove(&nid);
                }
                self.properties.retain(|(node, _), _| *node != nid);
            }
            self.ui.remove(w);
        }
        self.properties.retain(|(node, _), _| *node != id);
    }
    fn reset(&mut self) {
        let widgets: Vec<_> = self.by_id.values().copied().collect();
        for w in widgets {
            self.ui.remove(w);
        }
        self.by_id.clear();
        self.id_of.borrow_mut().clear();
        self.properties.clear();
        self.events.borrow_mut().clear();
    }
    fn set_root(&mut self, id: Id) {
        if let Some(&w) = self.by_id.get(&id) {
            self.ui.set_root(w);
        }
    }
    fn focused(&self, id: Id) -> bool {
        self.by_id
            .get(&id)
            .is_some_and(|w| self.ui.is_focused(*w) || self.widgets.focused(&self.ui, *w))
    }
    fn dragging(&self, id: Id) -> bool {
        self.by_id
            .get(&id)
            .is_some_and(|w| self.widgets.dragging(&self.ui, *w))
    }
    fn command(&mut self, id: Id, cmd: &str, value: &str) -> Option<Value> {
        let w = *self.by_id.get(&id)?;
        match cmd {
            "focus" => self.ui.request_focus(w),
            "reveal" => self.ui.request_reveal(w),
            "tabout" => self.ui.tab_out(w, if value == "-1" { -1 } else { 1 }),
            "bounds" => {
                let b = self.ui.bounds(w);
                return Some(json!({"x":b.x,"y":b.y,"w":b.w,"h":b.h}));
            }
            _ => self.widgets.command(&mut self.ui, w, cmd, value),
        }
        None
    }
    fn rows(&mut self, id: Id, start: i64, rows: &Value, meta: &Value, reset: bool) {
        if let Some(&w) = self.by_id.get(&id) {
            self.widgets.rows(&mut self.ui, w, start, rows, meta, reset);
        }
    }
    fn damage(&mut self, id: Id) {
        if let Some(&w) = self.by_id.get(&id) {
            self.ui.damage(Some(w));
        }
    }
    fn structural(&mut self) {
        self.ui.note_structural();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{builder::Inflater, inflate::Node};
    struct PlainFactory;
    impl WidgetFactory for PlainFactory {
        fn construct(&mut self, _: &str) -> Box<dyn Widget> {
            Box::new(caution_ui::Plain)
        }
        fn set_prop(&mut self, _: &mut Ui, _: WidgetId, _: &str, _: &Property) {}
        fn bind(&mut self, _: &mut Ui, _: WidgetId, _: &str, _: Option<Emit>) {}
        fn dragging(&self, _: &Ui, _: WidgetId) -> bool {
            false
        }
        fn command(&mut self, _: &mut Ui, _: WidgetId, _: &str, _: &str) {}
        fn rows(&mut self, _: &mut Ui, _: WidgetId, _: i64, _: &Value, _: &Value, _: bool) {}
    }
    #[test]
    fn real_arena_structure_properties_and_callbacks() {
        let mut inflater = Inflater::new(UiAdapter::new(Ui::new(), PlainFactory));
        let node:Node=serde_json::from_value(json!({"id":1,"type":"panel","p":{"width":200,"frame":[1,2,3,4],"on":["click"]},"kids":[{"id":2,"type":"panel"},{"id":3,"type":"panel"}]})).unwrap();
        inflater.mount(node);
        let root = inflater.builder.by_id[&1];
        let child = inflater.builder.by_id[&2];
        assert_eq!(inflater.builder.ui.core(root).unwrap().width, Some(200.));
        assert_eq!(
            inflater.builder.ui.core(root).unwrap().frame.unwrap(),
            caution_gfx::r(1., 2., 3., 4.)
        );
        assert_eq!(inflater.builder.ui.parent(child), Some(root));
        let click = inflater
            .builder
            .ui
            .core(root)
            .unwrap()
            .on_click
            .clone()
            .unwrap();
        click(&mut inflater.builder.ui);
        let events = inflater.builder.take_events();
        assert_eq!(events.len(), 1);
        assert_eq!(
            inflater
                .event(events[0].id, &events[0].event, &events[0].args)
                .unwrap()
                .event,
            "click"
        );
        inflater.dispatch(&json!({"op":"move","id":2,"parent":3,"index":0}));
        assert_eq!(inflater.builder.by_id[&2], child);
        assert_eq!(
            inflater.builder.ui.parent(child),
            Some(inflater.builder.by_id[&3])
        );
        inflater.dispatch(&json!({"op":"remove","id":3}));
        assert!(!inflater.builder.ui.exists(child));
        assert!(!inflater.builder.by_id.contains_key(&2));
    }
}
