//! Port of menu.go and status.go.

use crate::session::Session;
use crate::types::*;
use caution_wire as wire;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

impl Session {
    pub fn set_menu(&self, menus: impl IntoIterator<Item = Menu>) {
        let mut handlers: HashMap<i64, Callback> = HashMap::new();
        let mut next = 0i64;
        fn conv(items: &[MenuItem], next: &mut i64, h: &mut HashMap<i64, Callback>) -> Value {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                if it.sep {
                    out.push(json!({"sep": true}));
                } else if !it.items.is_empty() {
                    out.push(json!({"title": it.title, "items": conv(&it.items, next, h)}));
                } else {
                    *next += 1;
                    let mut m = Map::new();
                    m.insert("id".into(), Value::from(*next));
                    m.insert("title".into(), Value::from(it.title.clone()));
                    if !it.key.is_empty() {
                        match wire::menu_combo(&it.key) {
                            Ok(k) => m.insert("key".into(), Value::from(k)),
                            Err(e) => panic!("caution: menu item {:?}: {}", it.title, e),
                        };
                    }
                    if it.checked {
                        m.insert("checked".into(), Value::Bool(true));
                    }
                    if it.disabled {
                        m.insert("disabled".into(), Value::Bool(true));
                    } else if let Some(f) = &it.on_pick {
                        h.insert(*next, f.clone());
                    }
                    out.push(Value::Object(m));
                }
            }
            Value::Array(out)
        }
        let specs: Vec<Value> = menus
            .into_iter()
            .map(|m| {
                let mut spec = Map::new();
                spec.insert("title".into(), Value::from(m.title.clone()));
                spec.insert("items".into(), conv(&m.items, &mut next, &mut handlers));
                if m.app {
                    spec.insert("app".into(), Value::Bool(true));
                }
                Value::Object(spec)
            })
            .collect();
        {
            let mut st = self.0.st.borrow_mut();
            st.menu_handlers = handlers;
            st.menu = Some(specs.clone());
        }
        self.push_if_mounted(json!({"op": "menu", "menu": specs}));
    }

    pub fn set_status_item(&self, si: Option<StatusItem>) {
        let mut handlers: HashMap<i64, Callback> = HashMap::new();
        let status = si.map(|si| {
            let mut next = 0i64;
            fn conv(items: &[MenuItem], next: &mut i64, h: &mut HashMap<i64, Callback>) -> Value {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    if it.sep {
                        out.push(json!({"sep": true}));
                    } else if !it.items.is_empty() {
                        out.push(json!({"title": it.title, "items": conv(&it.items, next, h)}));
                    } else {
                        let mut m = Map::new();
                        m.insert("title".into(), Value::from(it.title.clone()));
                        if it.checked {
                            m.insert("checked".into(), Value::Bool(true));
                        }
                        if let (Some(f), false) = (&it.on_pick, it.disabled) {
                            *next += 1;
                            h.insert(*next, f.clone());
                            m.insert("id".into(), Value::from(*next));
                        }
                        out.push(Value::Object(m));
                    }
                }
                Value::Array(out)
            }
            let mut m = Map::new();
            m.insert("title".into(), Value::from(si.title.clone()));
            m.insert("items".into(), conv(&si.items, &mut next, &mut handlers));
            if si.size > 0.0 {
                m.insert("size".into(), Value::from(si.size));
            }
            if !si.image.is_empty() {
                use base64::Engine;
                m.insert("image".into(), Value::from(base64::engine::general_purpose::STANDARD.encode(&si.image)));
                m.insert("template".into(), Value::Bool(si.template));
            }
            if !si.spans.is_empty() {
                let spans = si.spans.iter().map(|sp| json!({"text": sp.text, "tone": sp.tone.as_str()})).collect();
                m.insert("spans".into(), Value::Array(spans));
            }
            Value::Object(m)
        });
        {
            let mut st = self.0.st.borrow_mut();
            st.status_handlers = handlers;
            st.status = status.clone();
        }
        self.push_if_mounted(json!({"op": "status", "status": status}));
    }

    pub fn hide_window(&self) {
        self.window(wire::Window::Hide);
    }
    pub fn show_window(&self) {
        self.window(wire::Window::Show);
    }
    pub fn quit(&self) {
        self.window(wire::Window::Quit);
    }
    pub fn on_close_request(&self, f: impl Fn() -> bool + 'static) {
        self.0.st.borrow_mut().on_close = Some(std::rc::Rc::new(f));
        self.window(wire::Window::InterceptClose);
    }
    fn window(&self, cmd: wire::Window) {
        self.push_if_mounted(json!({"op": "window", "value": cmd.as_str()}));
    }
}
