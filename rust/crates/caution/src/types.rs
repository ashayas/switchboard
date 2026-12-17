//! Plain value types (Go structs and string enums from node.go, menu.go, status.go, …).

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;

/// `caution.Px`: `Some(v)`, for `A { left: px(0.0), .. }`.
pub fn px(v: f64) -> Option<f64> {
    Some(v)
}

/// Anchors (`caution.A`).
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct A {
    pub left: Option<f64>,
    pub right: Option<f64>,
    pub top: Option<f64>,
    pub bottom: Option<f64>,
    pub center_x: Option<f64>,
    pub center_y: Option<f64>,
}

impl A {
    pub const FILL: A = A {
        left: Some(0.0),
        right: Some(0.0),
        top: Some(0.0),
        bottom: Some(0.0),
        center_x: None,
        center_y: None,
    };
    pub const fn new() -> A {
        A { left: None, right: None, top: None, bottom: None, center_x: None, center_y: None }
    }
    pub const fn fill() -> A {
        A::FILL
    }
    pub const fn left(mut self, v: f64) -> A {
        self.left = Some(v);
        self
    }
    pub const fn right(mut self, v: f64) -> A {
        self.right = Some(v);
        self
    }
    pub const fn top(mut self, v: f64) -> A {
        self.top = Some(v);
        self
    }
    pub const fn bottom(mut self, v: f64) -> A {
        self.bottom = Some(v);
        self
    }
    pub const fn center_x(mut self, v: f64) -> A {
        self.center_x = Some(v);
        self
    }
    pub const fn center_y(mut self, v: f64) -> A {
        self.center_y = Some(v);
        self
    }
}

macro_rules! str_enum {
    ($(#[$m:meta])* $name:ident { $($var:ident => $s:expr),* $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name { $($var),* }
        impl $name {
            pub fn as_str(&self) -> &'static str {
                match self { $(Self::$var => $s),* }
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.as_str()) }
        }
        impl Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(self.as_str())
            }
        }
    };
}

str_enum!(Align { Start => "start", Center => "center", End => "end", Stretch => "stretch" });
str_enum!(Dock { Top => "top", Bottom => "bottom", Left => "left", Right => "right", Fill => "fill" });
str_enum!(Fit { Contain => "contain", Cover => "cover", Fill => "fill" });
str_enum!(MouseCursor {
    Arrow => "arrow", Pointer => "pointer", Text => "text",
    ColResize => "col-resize", RowResize => "row-resize",
});
str_enum!(SortDir { Asc => "asc", Desc => "desc" });
str_enum!(
    /// Table column kind. `Text` is Go's `ColText` (`""`).
    ColKind { Text => "", Button => "button", Checkbox => "checkbox", Progress => "progress" }
);
impl Default for ColKind {
    fn default() -> Self {
        ColKind::Text
    }
}
str_enum!(
    /// Status item tone. `Plain` is Go's `TonePlain` (`""`).
    Tone { Plain => "", Dim => "dim", Warn => "warn", Crit => "crit" }
);
impl Default for Tone {
    fn default() -> Self {
        Tone::Plain
    }
}
str_enum!(UnderStyle {
    Single => "single", Double => "double", Curly => "curly", Dotted => "dotted", Dashed => "dashed",
});
str_enum!(CursorShape { Block => "block", Bar => "bar", Underline => "underline" });

/// `caution.Icon`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Icon(pub Cow<'static, str>);
impl Icon {
    pub const TRASH: Icon = Icon(Cow::Borrowed("trash"));
    pub fn new(s: impl Into<String>) -> Icon {
        Icon(Cow::Owned(s.into()))
    }
}

/// Grid column (`caution.GridCol`). The default is a content-sized column.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct GridCol {
    pub px: f64,
    pub weight: f64,
    pub align: Option<Align>,
}
impl GridCol {
    pub fn fixed(px: f64) -> GridCol {
        GridCol { px, ..Default::default() }
    }
    pub fn fill(weight: f64) -> GridCol {
        GridCol { weight, ..Default::default() }
    }
    pub fn content() -> GridCol {
        GridCol::default()
    }
    pub fn align(mut self, a: Align) -> GridCol {
        self.align = Some(a);
        self
    }
}

fn no(b: &bool) -> bool {
    !*b
}

/// Rich text span (`caution.Span`); the JSON tags match Go.
#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Span {
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "no")]
    pub bold: bool,
    #[serde(default, skip_serializing_if = "no")]
    pub italic: bool,
    #[serde(default, skip_serializing_if = "no")]
    pub mono: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub color: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub bg: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub action: String,
    #[serde(default, skip_serializing_if = "no")]
    pub underline: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tip: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub font: String,
}
impl Span {
    pub fn new(text: impl Into<String>) -> Span {
        Span { text: text.into(), ..Default::default() }
    }
    pub fn bold(mut self) -> Span {
        self.bold = true;
        self
    }
    pub fn italic(mut self) -> Span {
        self.italic = true;
        self
    }
    pub fn mono(mut self) -> Span {
        self.mono = true;
        self
    }
    pub fn underline(mut self) -> Span {
        self.underline = true;
        self
    }
    pub fn color(mut self, c: impl Into<String>) -> Span {
        self.color = c.into();
        self
    }
    pub fn bg(mut self, c: impl Into<String>) -> Span {
        self.bg = c.into();
        self
    }
    pub fn action(mut self, a: impl Into<String>) -> Span {
        self.action = a.into();
        self
    }
    pub fn tip(mut self, t: impl Into<String>) -> Span {
        self.tip = t.into();
        self
    }
    pub fn font(mut self, f: impl Into<String>) -> Span {
        self.font = f.into();
        self
    }
}
impl From<&str> for Span {
    fn from(s: &str) -> Span {
        Span::new(s)
    }
}
impl From<String> for Span {
    fn from(s: String) -> Span {
        Span::new(s)
    }
}

/// Shader effect (`caution.FX`).
#[derive(Clone, Default, Debug, PartialEq)]
pub struct FX {
    pub frag: String,
    pub animate: bool,
    pub uniforms: BTreeMap<String, f64>,
}
impl FX {
    pub fn new(frag: impl Into<String>) -> FX {
        FX { frag: frag.into(), ..Default::default() }
    }
    pub fn animate(mut self, on: bool) -> FX {
        self.animate = on;
        self
    }
    pub fn uniform(mut self, k: impl Into<String>, v: f64) -> FX {
        self.uniforms.insert(k.into(), v);
        self
    }
    pub fn uniforms<K: Into<String>>(mut self, u: impl IntoIterator<Item = (K, f64)>) -> FX {
        for (k, v) in u {
            self.uniforms.insert(k.into(), v);
        }
        self
    }
}

/// Table column (`caution.Col`).
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Col {
    pub key: String,
    pub title: String,
    pub weight: f64,
    pub width: f64,
    pub kind: ColKind,
}
impl Col {
    pub fn new(key: impl Into<String>, title: impl Into<String>) -> Col {
        Col { key: key.into(), title: title.into(), ..Default::default() }
    }
    pub fn weight(mut self, w: f64) -> Col {
        self.weight = w;
        self
    }
    pub fn width(mut self, px: f64) -> Col {
        self.width = px;
        self
    }
    pub fn kind(mut self, k: ColKind) -> Col {
        self.kind = k;
        self
    }
}

/// Tree row (`caution.TreeItem`).
#[derive(Clone, Default, Debug, PartialEq)]
pub struct TreeItem {
    pub key: String,
    pub cells: Vec<String>,
    pub kids: Vec<TreeItem>,
}

pub type Callback = Rc<dyn Fn()>;

/// Context / pop-up menu entry (`caution.ContextItem`).
#[derive(Clone, Default)]
pub struct ContextItem {
    pub title: String,
    pub sep: bool,
    pub checked: bool,
    pub disabled: bool,
    pub on_pick: Option<Callback>,
}
impl ContextItem {
    pub fn new(title: impl Into<String>, f: impl Fn() + 'static) -> ContextItem {
        ContextItem { title: title.into(), on_pick: Some(Rc::new(f)), ..Default::default() }
    }
    pub fn sep() -> ContextItem {
        ContextItem { sep: true, ..Default::default() }
    }
    pub fn checked(mut self, b: bool) -> ContextItem {
        self.checked = b;
        self
    }
    pub fn disabled(mut self, b: bool) -> ContextItem {
        self.disabled = b;
        self
    }
}

/// Text selection menu entry (`caution.SelectionItem`).
#[derive(Clone, Default)]
pub struct SelectionItem {
    pub title: String,
    pub sep: bool,
    pub on_pick: Option<Rc<dyn Fn(i32, i32)>>,
}
impl SelectionItem {
    pub fn new(title: impl Into<String>, f: impl Fn(i32, i32) + 'static) -> SelectionItem {
        SelectionItem { title: title.into(), sep: false, on_pick: Some(Rc::new(f)) }
    }
    pub fn sep() -> SelectionItem {
        SelectionItem { sep: true, ..Default::default() }
    }
}

/// App menu (`caution.Menu`).
#[derive(Clone, Default)]
pub struct Menu {
    pub title: String,
    pub items: Vec<MenuItem>,
    pub app: bool,
}
impl Menu {
    pub fn new(title: impl Into<String>, items: impl IntoIterator<Item = MenuItem>) -> Menu {
        Menu { title: title.into(), items: items.into_iter().collect(), app: false }
    }
    pub fn app(mut self) -> Menu {
        self.app = true;
        self
    }
}

/// Menu entry (`caution.MenuItem`).
#[derive(Clone, Default)]
pub struct MenuItem {
    pub title: String,
    pub key: String,
    pub on_pick: Option<Callback>,
    pub sep: bool,
    pub items: Vec<MenuItem>,
    pub checked: bool,
    pub disabled: bool,
}
impl MenuItem {
    pub fn new(title: impl Into<String>, f: impl Fn() + 'static) -> MenuItem {
        MenuItem { title: title.into(), on_pick: Some(Rc::new(f)), ..Default::default() }
    }
    pub fn sep() -> MenuItem {
        MenuItem { sep: true, ..Default::default() }
    }
    pub fn submenu(title: impl Into<String>, items: impl IntoIterator<Item = MenuItem>) -> MenuItem {
        MenuItem { title: title.into(), items: items.into_iter().collect(), ..Default::default() }
    }
    pub fn key(mut self, k: impl Into<String>) -> MenuItem {
        self.key = k.into();
        self
    }
    pub fn checked(mut self, b: bool) -> MenuItem {
        self.checked = b;
        self
    }
    pub fn disabled(mut self, b: bool) -> MenuItem {
        self.disabled = b;
        self
    }
}

/// Menu-bar status item (`caution.StatusItem`).
#[derive(Clone, Default)]
pub struct StatusItem {
    pub title: String,
    pub spans: Vec<StatusSpan>,
    pub size: f64,
    pub items: Vec<MenuItem>,
    /// PNG drawn 18pt tall, so a 36px-high image is sharp on retina.
    pub image: Vec<u8>,
    pub template: bool,
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct StatusSpan {
    pub text: String,
    pub tone: Tone,
}
impl StatusSpan {
    pub fn new(text: impl Into<String>, tone: Tone) -> StatusSpan {
        StatusSpan { text: text.into(), tone }
    }
}

/// A dropped file (`caution.File`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct File {
    pub name: String,
    pub type_: String,
    pub data: Vec<u8>,
}

/// Native file dialog request (`caution.FileDialog`).
#[derive(Clone, Default, Debug)]
pub struct FileDialog {
    pub title: String,
    pub name: String,
    pub types: Vec<String>,
    pub folders: bool,
    pub multiple: bool,
}

/// Text measurement options (`caution.TextOpts`).
#[derive(Clone, Default, Debug)]
pub struct TextOpts {
    pub family: String,
    pub weight: i32,
    pub italic: bool,
    pub mono: bool,
}

pub use caution_wire::{ColorScheme, Motion};

/// SDK error (`ErrUnsupported`, `ErrDisconnected`, transport errors).
#[derive(Debug)]
pub enum Error {
    /// The client does not support this.
    Unsupported,
    /// The client disconnected.
    Disconnected,
    /// The client reported an error.
    Client(String),
    Io(std::io::Error),
    Tls(String),
    Other(String),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unsupported => f.write_str("caution: the client does not support this"),
            Error::Disconnected => f.write_str("caution: the client disconnected"),
            Error::Client(s) => write!(f, "caution: client: {s}"),
            Error::Io(e) => write!(f, "{e}"),
            Error::Tls(s) => write!(f, "caution: tls: {s}"),
            Error::Other(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

/// Uniform names the client fills in for shaders.
pub const U_RATE: &str = caution_wire::U_RATE;
pub const U_RATE_EASE: &str = caution_wire::U_RATE_EASE;
pub const U_FPS: &str = caution_wire::U_FPS;
