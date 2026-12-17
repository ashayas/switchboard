//! Go inflate.go property decoders. Invalid present values reset fields; absent
//! values are handled by the caller and preserve the current widget state.
use crate::inflate::Props;
use serde_json::Value;
use std::collections::BTreeMap;
#[derive(Clone, Debug, PartialEq)]
pub enum Color {
    Token(String),
    Hex(String),
}
pub fn color(v: &Value) -> Option<Color> {
    let s = v.as_str()?;
    if s.is_empty() {
        None
    } else if let Some(t) = s.strip_prefix('$') {
        Some(Color::Token(t.into()))
    } else {
        Some(Color::Hex(s.into()))
    }
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Anchors {
    pub left: Option<f32>,
    pub right: Option<f32>,
    pub top: Option<f32>,
    pub bottom: Option<f32>,
    pub center_x: Option<f32>,
    pub center_y: Option<f32>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum StackSize {
    Fixed(f32),
    Fill(f32),
    Content,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    pub frag: String,
    pub uniforms: BTreeMap<String, f32>,
    pub animate: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Shadow {
    pub blur: f32,
    pub color: Color,
    pub dx: f32,
    pub dy: f32,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContextItem {
    pub id: i64,
    pub title: String,
    pub sep: bool,
    pub checked: bool,
    pub disabled: bool,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
    pub color: Option<Color>,
    pub bg: Option<Color>,
    pub action: String,
    pub font: String,
    pub underline: bool,
    pub tip: String,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Column {
    pub key: String,
    pub title: String,
    pub weight: f32,
    pub width: f32,
    pub kind: String,
}
#[derive(Clone, Debug, PartialEq)]
pub struct GridTrack {
    pub kind: String,
    pub px: f32,
    pub weight: f32,
    pub align: String,
}
pub fn num(v: &Value) -> Option<f32> {
    v.as_f64().map(|n| n as f32)
}
pub fn number(v: &Value) -> f32 {
    num(v).unwrap_or(0.)
}
pub fn string(v: &Value) -> String {
    v.as_str().unwrap_or("").into()
}
pub fn boolean(v: &Value) -> bool {
    v.as_bool().unwrap_or(false)
}
pub fn radius(v: &Value) -> [f32; 4] {
    if let Some(n) = num(v) {
        [n; 4]
    } else {
        [
            number(&v["tl"]),
            number(&v["tr"]),
            number(&v["br"]),
            number(&v["bl"]),
        ]
    }
}
pub fn anchors(v: &Value) -> Option<Anchors> {
    v.as_object()?;
    Some(Anchors {
        left: num(&v["left"]),
        right: num(&v["right"]),
        top: num(&v["top"]),
        bottom: num(&v["bottom"]),
        center_x: num(&v["centerX"]),
        center_y: num(&v["centerY"]),
    })
}
pub fn frame(v: &Value) -> Option<[f32; 4]> {
    let a = v.as_array()?;
    if a.len() != 4 {
        return None;
    }
    Some([num(&a[0])?, num(&a[1])?, num(&a[2])?, num(&a[3])?])
}
pub fn float_map(v: &Value) -> BTreeMap<String, f32> {
    v.as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| num(v).map(|n| (k.clone(), n)))
                .collect()
        })
        .unwrap_or_default()
}
pub fn effect(v: &Value) -> Option<Effect> {
    v.as_object()?;
    let frag = string(&v["frag"]);
    if frag.is_empty() {
        return None;
    }
    Some(Effect {
        frag,
        uniforms: float_map(&v["uniforms"]),
        animate: boolean(&v["animate"]),
    })
}
pub fn stack(v: &Value) -> StackSize {
    match v["kind"].as_str() {
        Some("fixed") => num(&v["px"])
            .map(StackSize::Fixed)
            .unwrap_or(StackSize::Content),
        Some("fill") => StackSize::Fill(num(&v["weight"]).unwrap_or(1.)),
        _ => StackSize::Content,
    }
}
pub fn shadow(v: &Value) -> Option<Shadow> {
    v.as_object()?;
    Some(Shadow {
        blur: num(&v["blur"]).unwrap_or(10.),
        color: color(&v["color"]).unwrap_or(Color::Hex("#00000080".into())),
        dx: number(&v["dx"]),
        dy: number(&v["dy"]),
    })
}
pub fn context(v: &Value) -> Vec<ContextItem> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|v| ContextItem {
                    id: number(&v["id"]) as i64,
                    title: string(&v["title"]),
                    sep: boolean(&v["sep"]),
                    checked: boolean(&v["checked"]),
                    disabled: boolean(&v["disabled"]),
                })
                .collect()
        })
        .unwrap_or_default()
}
pub fn spans(v: &Value) -> Vec<Span> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|v| Span {
                    text: string(&v["text"]),
                    bold: boolean(&v["bold"]),
                    italic: boolean(&v["italic"]),
                    mono: boolean(&v["mono"]),
                    color: color(&v["color"]),
                    bg: color(&v["bg"]),
                    action: string(&v["action"]),
                    font: string(&v["font"]),
                    underline: boolean(&v["underline"]),
                    tip: string(&v["tip"]),
                })
                .collect()
        })
        .unwrap_or_default()
}
pub fn columns(v: &Value) -> Vec<Column> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|v| Column {
                    key: string(&v["key"]),
                    title: string(&v["title"]),
                    weight: number(&v["weight"]),
                    width: number(&v["width"]),
                    kind: string(&v["kind"]),
                })
                .collect()
        })
        .unwrap_or_default()
}
pub fn tracks(v: &Value) -> Vec<GridTrack> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|v| GridTrack {
                    kind: match v["kind"].as_str() {
                        Some("fixed") => "fixed",
                        Some("fill") => "fill",
                        _ => "content",
                    }
                    .into(),
                    px: number(&v["px"]),
                    weight: number(&v["weight"]),
                    align: string(&v["align"]),
                })
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq)]
pub enum Property {
    Number(f32),
    Integer(i64),
    OptionalNumber(Option<f32>),
    Text(String),
    Bool(bool),
    Color(Option<Color>),
    Radius([f32; 4]),
    Frame(Option<[f32; 4]>),
    Anchors(Option<Anchors>),
    Stack(StackSize),
    Effect(Option<Effect>),
    Shadow(Option<Shadow>),
    Context(Vec<ContextItem>),
    Spans(Vec<Span>),
    Floats(BTreeMap<String, f32>),
    Columns(Vec<Column>),
    Tracks(Vec<GridTrack>),
    Options(Vec<String>),
    Json(Value),
}
pub(crate) fn scalar(p: &Props, key: &str, kind: char, default: f32) -> Option<Property> {
    let v = p.get(key)?;
    Some(match kind {
        's' => Property::Text(string(v)),
        'b' => Property::Bool(boolean(v)),
        'i' => Property::Integer(num(v).unwrap_or(default) as i64),
        'p' => Property::OptionalNumber(num(v)),
        _ => Property::Number(num(v).unwrap_or(default)),
    })
}
