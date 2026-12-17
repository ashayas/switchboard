//! Port of termgrid.go: types for the terminal grid widget and its event dispatch.

use crate::node::Node;
use crate::types::{CursorShape, UnderStyle};
use caution_wire::Event;
use serde::Serialize;
use serde_json::Value;

fn no(b: &bool) -> bool {
    !*b
}
fn zero(v: &i32) -> bool {
    *v == 0
}

/// One styled run on a terminal line (`caution.TermRun`).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TermRun {
    pub x: i32,
    #[serde(rename = "t")]
    pub text: String,
    #[serde(rename = "w", skip_serializing_if = "zero")]
    pub cells: i32,
    #[serde(rename = "f", skip_serializing_if = "String::is_empty")]
    pub fg: String,
    #[serde(rename = "b", skip_serializing_if = "String::is_empty")]
    pub bg: String,
    #[serde(rename = "bo", skip_serializing_if = "no")]
    pub bold: bool,
    #[serde(rename = "it", skip_serializing_if = "no")]
    pub italic: bool,
    #[serde(rename = "fa", skip_serializing_if = "no")]
    pub faint: bool,
    #[serde(rename = "u", skip_serializing_if = "no")]
    pub under: bool,
    #[serde(rename = "us", skip_serializing_if = "Option::is_none")]
    pub under_style: Option<UnderStyle>,
    #[serde(rename = "uc", skip_serializing_if = "String::is_empty")]
    pub under_color: String,
    #[serde(rename = "s", skip_serializing_if = "no")]
    pub strike: bool,
}

/// The terminal cursor (`caution.TermCursor`).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct TermCursor {
    pub x: i32,
    pub y: i32,
    #[serde(rename = "w", skip_serializing_if = "zero")]
    pub cells: i32,
    #[serde(rename = "v")]
    pub visible: bool,
    #[serde(skip_serializing_if = "no")]
    pub blink: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shape: Option<CursorShape>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ch: String,
    #[serde(rename = "f", skip_serializing_if = "String::is_empty")]
    pub fg: String,
    #[serde(rename = "b", skip_serializing_if = "String::is_empty")]
    pub bg: String,
}

/// A key or text event from a focused terminal grid.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TermInput {
    pub key: String,
    pub text: String,
    pub paste: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MouseKind {
    Press,
    Release,
    Drag,
    Wheel,
    Motion,
    Other(String),
}
impl MouseKind {
    pub fn as_str(&self) -> &str {
        match self {
            MouseKind::Press => "press",
            MouseKind::Release => "release",
            MouseKind::Drag => "drag",
            MouseKind::Wheel => "wheel",
            MouseKind::Motion => "motion",
            MouseKind::Other(s) => s,
        }
    }
    pub fn parse(s: &str) -> MouseKind {
        match s {
            "press" => MouseKind::Press,
            "release" => MouseKind::Release,
            "drag" => MouseKind::Drag,
            "wheel" => MouseKind::Wheel,
            "motion" => MouseKind::Motion,
            o => MouseKind::Other(o.to_string()),
        }
    }
}
impl Default for MouseKind {
    fn default() -> Self {
        MouseKind::Other(String::new())
    }
}

/// A mouse event in grid cells (`caution.TermMouse`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TermMouse {
    pub kind: MouseKind,
    pub x: i32,
    pub y: i32,
    pub button: i32,
    pub dx: i32,
    pub dy: i32,
    pub count: i32,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

pub(crate) fn to_int(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().map_or(0, |f| f as i64),
        _ => 0,
    }
}

pub(crate) fn to_i32(v: Option<&Value>) -> i32 {
    to_int(v).clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

pub(crate) fn dispatch_term(n: &Node, ev: &Event, value: &Value) {
    let empty = serde_json::Map::new();
    let v = value.as_object().unwrap_or(&empty);
    let b = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    match ev {
        Event::TermFocus => {
            let h = n.0.borrow().h.term_focus.clone();
            if let (Some(f), Some(on)) = (h, value.as_bool()) {
                f(on);
            }
        }
        Event::TermInput => {
            let h = n.0.borrow().h.term_input.clone();
            if let Some(f) = h {
                f(&TermInput {
                    key: s("k"),
                    text: s("t"),
                    paste: b("paste"),
                    ctrl: b("ctrl"),
                    alt: b("alt"),
                    shift: b("shift"),
                    meta: b("meta"),
                });
            }
        }
        Event::TermMouse => {
            let h = n.0.borrow().h.term_mouse.clone();
            if let Some(f) = h {
                f(&TermMouse {
                    kind: MouseKind::parse(&s("kind")),
                    x: to_i32(v.get("x")),
                    y: to_i32(v.get("y")),
                    button: to_i32(v.get("button")),
                    dx: to_i32(v.get("dx")),
                    dy: to_i32(v.get("dy")),
                    count: to_i32(v.get("count")),
                    shift: b("shift"),
                    ctrl: b("ctrl"),
                    alt: b("alt"),
                });
            }
        }
        Event::GridSize => {
            let h = n.0.borrow().h.term_size.clone();
            if let Some(f) = h {
                let (c, r) = (to_i32(v.get("cols")), to_i32(v.get("rows")));
                if c > 0 && r > 0 {
                    f(c, r);
                }
            }
        }
        _ => {}
    }
}
