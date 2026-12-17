//! Go wire constants and helpers. Rust uses typed string enums for known protocol values;
//! unknown values are retained in the Unknown variant, matching Go string aliases.
//! `to_go_json` matches Go `encoding/json` float formatting and HTML escaping.
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Panel,
    Label,
    RichText,
    Button,
    Checkbox,
    TextField,
    TextArea,
    VStack,
    HStack,
    Dock,
    Flow,
    Scroll,
    Grid,
    Split,
    Table,
    Tree,
    Select,
    Progress,
    Slider,
    Radio,
    Tabs,
    Dialog,
    Image,
    Shader,
    Glass,
    Veil,
    TermGrid,
    Unknown(String),
}
impl Type {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Panel => "panel",
            Self::Label => "label",
            Self::RichText => "richtext",
            Self::Button => "button",
            Self::Checkbox => "checkbox",
            Self::TextField => "textfield",
            Self::TextArea => "textarea",
            Self::VStack => "vstack",
            Self::HStack => "hstack",
            Self::Dock => "dock",
            Self::Flow => "flow",
            Self::Scroll => "scroll",
            Self::Grid => "grid",
            Self::Split => "split",
            Self::Table => "table",
            Self::Tree => "tree",
            Self::Select => "select",
            Self::Progress => "progress",
            Self::Slider => "slider",
            Self::Radio => "radio",
            Self::Tabs => "tabs",
            Self::Dialog => "dialog",
            Self::Image => "image",
            Self::Shader => "shader",
            Self::Glass => "glass",
            Self::Veil => "veil",
            Self::TermGrid => "termgrid",
            Self::Unknown(value) => value,
        }
    }
}
impl Default for Type {
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}
impl Serialize for Type {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}
impl<'de> Deserialize<'de> for Type {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "panel" => Self::Panel,
            "label" => Self::Label,
            "richtext" => Self::RichText,
            "button" => Self::Button,
            "checkbox" => Self::Checkbox,
            "textfield" => Self::TextField,
            "textarea" => Self::TextArea,
            "vstack" => Self::VStack,
            "hstack" => Self::HStack,
            "dock" => Self::Dock,
            "flow" => Self::Flow,
            "scroll" => Self::Scroll,
            "grid" => Self::Grid,
            "split" => Self::Split,
            "table" => Self::Table,
            "tree" => Self::Tree,
            "select" => Self::Select,
            "progress" => Self::Progress,
            "slider" => Self::Slider,
            "radio" => Self::Radio,
            "tabs" => Self::Tabs,
            "dialog" => Self::Dialog,
            "image" => Self::Image,
            "shader" => Self::Shader,
            "glass" => Self::Glass,
            "veil" => Self::Veil,
            "termgrid" => Self::TermGrid,
            _ => Self::Unknown(s),
        })
    }
}

pub const TYPES: &[Type] = &[
    Type::Panel,
    Type::Label,
    Type::RichText,
    Type::Button,
    Type::Checkbox,
    Type::TextField,
    Type::TextArea,
    Type::VStack,
    Type::HStack,
    Type::Dock,
    Type::Flow,
    Type::Scroll,
    Type::Grid,
    Type::Split,
    Type::Table,
    Type::Tree,
    Type::Select,
    Type::Progress,
    Type::Slider,
    Type::Radio,
    Type::Tabs,
    Type::Dialog,
    Type::Image,
    Type::Shader,
    Type::Glass,
    Type::Veil,
    Type::TermGrid,
];
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Event {
    Click,
    Toggle,
    Input,
    Commit,
    Submit,
    Tab,
    LargePaste,
    Nav,
    Height,
    Select,
    Dismiss,
    Sort,
    RowSelect,
    RowActivate,
    CellActivate,
    ColResize,
    SplitResize,
    VisibleRange,
    Context,
    SelContext,
    PopMenu,
    SpanClick,
    Bounds,
    Pick,
    Drag,
    Drop,
    Wheel,
    RPick,
    RDrag,
    RDrop,
    TermInput,
    TermMouse,
    GridSize,
    TermFocus,
    Resize,
    Menu,
    Key,
    Aux,
    Fullscreen,
    Focus,
    Visible,
    Idle,
    FileDrag,
    FileDrop,
    Status,
    Close,
    System,
    Unknown(String),
}
impl Event {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Click => "click",
            Self::Toggle => "toggle",
            Self::Input => "input",
            Self::Commit => "commit",
            Self::Submit => "submit",
            Self::Tab => "tab",
            Self::LargePaste => "large-paste",
            Self::Nav => "nav",
            Self::Height => "height",
            Self::Select => "select",
            Self::Dismiss => "dismiss",
            Self::Sort => "sort",
            Self::RowSelect => "row-select",
            Self::RowActivate => "row-activate",
            Self::CellActivate => "cell-activate",
            Self::ColResize => "col-resize",
            Self::SplitResize => "split-resize",
            Self::VisibleRange => "visible-range",
            Self::Context => "context",
            Self::SelContext => "selection-context",
            Self::PopMenu => "pop-menu",
            Self::SpanClick => "span-click",
            Self::Bounds => "bounds",
            Self::Pick => "pick",
            Self::Drag => "drag",
            Self::Drop => "drop",
            Self::Wheel => "wheel",
            Self::RPick => "rpick",
            Self::RDrag => "rdrag",
            Self::RDrop => "rdrop",
            Self::TermInput => "term-input",
            Self::TermMouse => "term-mouse",
            Self::GridSize => "grid-size",
            Self::TermFocus => "term-focus",
            Self::Resize => "resize",
            Self::Menu => "menu",
            Self::Key => "key",
            Self::Aux => "aux",
            Self::Fullscreen => "fullscreen",
            Self::Focus => "focus",
            Self::Visible => "visible",
            Self::Idle => "idle",
            Self::FileDrag => "filedrag",
            Self::FileDrop => "filedrop",
            Self::Status => "status",
            Self::Close => "close",
            Self::System => "system",
            Self::Unknown(value) => value,
        }
    }
}
impl Default for Event {
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}
impl Serialize for Event {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}
impl<'de> Deserialize<'de> for Event {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "click" => Self::Click,
            "toggle" => Self::Toggle,
            "input" => Self::Input,
            "commit" => Self::Commit,
            "submit" => Self::Submit,
            "tab" => Self::Tab,
            "large-paste" => Self::LargePaste,
            "nav" => Self::Nav,
            "height" => Self::Height,
            "select" => Self::Select,
            "dismiss" => Self::Dismiss,
            "sort" => Self::Sort,
            "row-select" => Self::RowSelect,
            "row-activate" => Self::RowActivate,
            "cell-activate" => Self::CellActivate,
            "col-resize" => Self::ColResize,
            "split-resize" => Self::SplitResize,
            "visible-range" => Self::VisibleRange,
            "context" => Self::Context,
            "selection-context" => Self::SelContext,
            "pop-menu" => Self::PopMenu,
            "span-click" => Self::SpanClick,
            "bounds" => Self::Bounds,
            "pick" => Self::Pick,
            "drag" => Self::Drag,
            "drop" => Self::Drop,
            "wheel" => Self::Wheel,
            "rpick" => Self::RPick,
            "rdrag" => Self::RDrag,
            "rdrop" => Self::RDrop,
            "term-input" => Self::TermInput,
            "term-mouse" => Self::TermMouse,
            "grid-size" => Self::GridSize,
            "term-focus" => Self::TermFocus,
            "resize" => Self::Resize,
            "menu" => Self::Menu,
            "key" => Self::Key,
            "aux" => Self::Aux,
            "fullscreen" => Self::Fullscreen,
            "focus" => Self::Focus,
            "visible" => Self::Visible,
            "idle" => Self::Idle,
            "filedrag" => Self::FileDrag,
            "filedrop" => Self::FileDrop,
            "status" => Self::Status,
            "close" => Self::Close,
            "system" => Self::System,
            _ => Self::Unknown(s),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DropPhase {
    Start,
    Data,
    End,
    Unknown(String),
}
impl DropPhase {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Start => "start",
            Self::Data => "data",
            Self::End => "end",
            Self::Unknown(value) => value,
        }
    }
}
impl Default for DropPhase {
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}
impl Serialize for DropPhase {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}
impl<'de> Deserialize<'de> for DropPhase {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "start" => Self::Start,
            "data" => Self::Data,
            "end" => Self::End,
            _ => Self::Unknown(s),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    Set,
    Insert,
    Remove,
    Move,
    Rows,
    Theme,
    Metrics,
    Menu,
    Title,
    Keys,
    Resource,
    Play,
    Stop,
    Sounds,
    Fonts,
    Cmd,
    Motion,
    Cookie,
    Clip,
    Save,
    Status,
    Window,
    Idle,
    Request,
    Unknown(String),
}
impl Op {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Set => "set",
            Self::Insert => "insert",
            Self::Remove => "remove",
            Self::Move => "move",
            Self::Rows => "rows",
            Self::Theme => "theme",
            Self::Metrics => "metrics",
            Self::Menu => "menu",
            Self::Title => "title",
            Self::Keys => "keys",
            Self::Resource => "resource",
            Self::Play => "play",
            Self::Stop => "stop",
            Self::Sounds => "sounds",
            Self::Fonts => "fonts",
            Self::Cmd => "cmd",
            Self::Motion => "motion",
            Self::Cookie => "cookie",
            Self::Clip => "clipboard",
            Self::Save => "save",
            Self::Status => "status",
            Self::Window => "window",
            Self::Idle => "idle",
            Self::Request => "request",
            Self::Unknown(value) => value,
        }
    }
}
impl Default for Op {
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}
impl Serialize for Op {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}
impl<'de> Deserialize<'de> for Op {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "set" => Self::Set,
            "insert" => Self::Insert,
            "remove" => Self::Remove,
            "move" => Self::Move,
            "rows" => Self::Rows,
            "theme" => Self::Theme,
            "metrics" => Self::Metrics,
            "menu" => Self::Menu,
            "title" => Self::Title,
            "keys" => Self::Keys,
            "resource" => Self::Resource,
            "play" => Self::Play,
            "stop" => Self::Stop,
            "sounds" => Self::Sounds,
            "fonts" => Self::Fonts,
            "cmd" => Self::Cmd,
            "motion" => Self::Motion,
            "cookie" => Self::Cookie,
            "clipboard" => Self::Clip,
            "save" => Self::Save,
            "status" => Self::Status,
            "window" => Self::Window,
            "idle" => Self::Idle,
            "request" => Self::Request,
            _ => Self::Unknown(s),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Request {
    Clipboard,
    OpenURL,
    Notify,
    OpenDialog,
    SaveDialog,
    Badge,
    Unknown(String),
}
impl Request {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Clipboard => "clipboard",
            Self::OpenURL => "open-url",
            Self::Notify => "notify",
            Self::OpenDialog => "open-dialog",
            Self::SaveDialog => "save-dialog",
            Self::Badge => "badge",
            Self::Unknown(value) => value,
        }
    }
}
impl Default for Request {
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}
impl Serialize for Request {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}
impl<'de> Deserialize<'de> for Request {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "clipboard" => Self::Clipboard,
            "open-url" => Self::OpenURL,
            "notify" => Self::Notify,
            "open-dialog" => Self::OpenDialog,
            "save-dialog" => Self::SaveDialog,
            "badge" => Self::Badge,
            _ => Self::Unknown(s),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ColorScheme {
    Light,
    Dark,
    Unknown(String),
}
impl ColorScheme {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::Unknown(value) => value,
        }
    }
}
impl Default for ColorScheme {
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}
impl Serialize for ColorScheme {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}
impl<'de> Deserialize<'de> for ColorScheme {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::Unknown(s),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Motion {
    System,
    Full,
    Reduced,
    Unknown(String),
}
impl Motion {
    pub fn as_str(&self) -> &str {
        match self {
            Self::System => "system",
            Self::Full => "full",
            Self::Reduced => "reduced",
            Self::Unknown(value) => value,
        }
    }
}
impl Default for Motion {
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}
impl Serialize for Motion {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}
impl<'de> Deserialize<'de> for Motion {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "system" => Self::System,
            "full" => Self::Full,
            "reduced" => Self::Reduced,
            _ => Self::Unknown(s),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Cmd {
    Focus,
    Reveal,
    Clear,
    Value,
    Insert,
    TabOut,
    Bounds,
    Unknown(String),
}
impl Cmd {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Focus => "focus",
            Self::Reveal => "reveal",
            Self::Clear => "clear",
            Self::Value => "value",
            Self::Insert => "insert",
            Self::TabOut => "tabout",
            Self::Bounds => "bounds",
            Self::Unknown(value) => value,
        }
    }
}
impl Default for Cmd {
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}
impl Serialize for Cmd {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}
impl<'de> Deserialize<'de> for Cmd {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "focus" => Self::Focus,
            "reveal" => Self::Reveal,
            "clear" => Self::Clear,
            "value" => Self::Value,
            "insert" => Self::Insert,
            "tabout" => Self::TabOut,
            "bounds" => Self::Bounds,
            _ => Self::Unknown(s),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Window {
    Hide,
    Show,
    Quit,
    InterceptClose,
    Unknown(String),
}
impl Window {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Hide => "hide",
            Self::Show => "show",
            Self::Quit => "quit",
            Self::InterceptClose => "intercept-close",
            Self::Unknown(value) => value,
        }
    }
}
impl Default for Window {
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}
impl Serialize for Window {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}
impl<'de> Deserialize<'de> for Window {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "hide" => Self::Hide,
            "show" => Self::Show,
            "quit" => Self::Quit,
            "intercept-close" => Self::InterceptClose,
            _ => Self::Unknown(s),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Msg {
    Mount,
    Patch,
    Resume,
    Event,
    Denied,
    Reply,
    Unknown(String),
}
impl Msg {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Mount => "mount",
            Self::Patch => "patch",
            Self::Resume => "resume",
            Self::Event => "ev",
            Self::Denied => "denied",
            Self::Reply => "reply",
            Self::Unknown(value) => value,
        }
    }
}
impl Default for Msg {
    fn default() -> Self {
        Self::Unknown(String::new())
    }
}
impl Serialize for Msg {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}
impl<'de> Deserialize<'de> for Msg {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "mount" => Self::Mount,
            "patch" => Self::Patch,
            "resume" => Self::Resume,
            "ev" => Self::Event,
            "denied" => Self::Denied,
            "reply" => Self::Reply,
            _ => Self::Unknown(s),
        })
    }
}

pub const PROP_ALIGN: &str = "align";
pub const PROP_ALT: &str = "alt";
pub const PROP_ANIMATE: &str = "animate";
pub const PROP_ANCHORS: &str = "anchors";
pub const PROP_AXIS: &str = "axis";
pub const PROP_BG: &str = "bg";
pub const PROP_BORDER_COLOR: &str = "borderColor";
pub const PROP_BORDER_WIDTH: &str = "borderWidth";
pub const PROP_CARD_HEIGHT: &str = "cardHeight";
pub const PROP_CARD_WIDTH: &str = "cardWidth";
pub const PROP_CHECKED: &str = "checked";
pub const PROP_CLIPS: &str = "clips";
pub const PROP_COL_GAP: &str = "colGap";
pub const PROP_COLOR: &str = "color";
pub const PROP_COLUMNS: &str = "columns";
pub const PROP_CONTEXT: &str = "context";
pub const PROP_CURSOR: &str = "cursor";
pub const PROP_DEBOUNCE: &str = "debounce";
pub const PROP_DEFAULT: &str = "default";
pub const PROP_DISABLED: &str = "disabled";
pub const PROP_DOCK: &str = "dock";
pub const PROP_EFFECT: &str = "effect";
pub const PROP_ENTER_SENDS: &str = "enterSends";
pub const PROP_FADE_IN: &str = "fadeIn";
pub const PROP_FADE_OUT: &str = "fadeOut";
pub const PROP_FG: &str = "fg";
pub const PROP_FIT: &str = "fit";
pub const PROP_FONT: &str = "font";
pub const PROP_FRAG: &str = "frag";
pub const PROP_FRAME: &str = "frame";
pub const PROP_GAP: &str = "gap";
pub const PROP_HEIGHT: &str = "height";
pub const PROP_HOVER_FILL: &str = "hoverFill";
pub const PROP_ICON: &str = "icon";
pub const PROP_INSET_BOTTOM: &str = "insetBottom";
pub const PROP_ITALIC: &str = "italic";
pub const PROP_LABEL: &str = "label";
pub const PROP_MAX: &str = "max";
pub const PROP_MIN: &str = "min";
pub const PROP_MIN_A: &str = "minA";
pub const PROP_MIN_B: &str = "minB";
pub const PROP_MONO: &str = "mono";
pub const PROP_MOUSE_CURSOR: &str = "mouseCursor";
pub const PROP_NAV_KEYS: &str = "navKeys";
pub const PROP_NO_FADE: &str = "noFade";
pub const PROP_ON: &str = "on";
pub const PROP_OPTIONS: &str = "options";
pub const PROP_PAD: &str = "pad";
pub const PROP_PADDING: &str = "padding";
pub const PROP_POP_MENU: &str = "popMenu";
pub const PROP_PIN_END: &str = "pinEnd";
pub const PROP_PLACEHOLDER: &str = "placeholder";
pub const PROP_POS: &str = "pos";
pub const PROP_PRIMARY: &str = "primary";
pub const PROP_RADIUS: &str = "radius";
pub const PROP_ROW_COUNT: &str = "rowCount";
pub const PROP_ROW_GAP: &str = "rowGap";
pub const PROP_ROW_HEIGHT: &str = "rowHeight";
pub const PROP_ROW_KEY: &str = "rowKey";
pub const PROP_ROWS: &str = "rows";
pub const PROP_MAX_ROWS: &str = "maxRows";
pub const PROP_SELECTABLE: &str = "selectable";
pub const PROP_CLICK_THROUGH: &str = "clickThrough";
pub const PROP_SINGLE_LINE: &str = "singleLine";
pub const PROP_SELECTED: &str = "selected";
pub const PROP_SELECTED_KEY: &str = "selectedKey";
pub const PROP_SELECTION_CONTEXT: &str = "selectionContext";
pub const PROP_SENSITIVE: &str = "sensitive";
pub const PROP_SHADOW: &str = "shadow";
pub const PROP_SLIDE_IN: &str = "slideIn";
pub const PROP_SLIDE_OUT: &str = "slideOut";
pub const PROP_SIZE: &str = "size";
pub const PROP_SORT_DIR: &str = "sortDir";
pub const PROP_SORT_KEY: &str = "sortKey";
pub const PROP_SOUND: &str = "sound";
pub const PROP_SPAN: &str = "span";
pub const PROP_SPACING: &str = "spacing";
pub const PROP_SPANS: &str = "spans";
pub const PROP_SRC: &str = "src";
pub const PROP_STACK: &str = "stack";
pub const PROP_STEP: &str = "step";
pub const PROP_STICK_BOTTOM: &str = "stickBottom";
pub const PROP_TEXT: &str = "text";
pub const PROP_TIP: &str = "tip";
pub const PROP_TITLE: &str = "title";
pub const PROP_UNIFORMS: &str = "uniforms";
pub const PROP_VALUE: &str = "value";
pub const PROP_WEIGHT: &str = "weight";
pub const PROP_WIDTH: &str = "width";
pub const PROP_WINDOW_DRAG: &str = "windowDrag";
pub const PROP_WRAP: &str = "wrap";
pub const PROP_LINE_PREFIX: &str = "line:";
pub const MAX_CHUNK: usize = 384 << 10;
pub const MAX_DROP_FILES: usize = 1024;
pub const REPLY_UNSUPPORTED: &str = "unsupported";
pub const U_RATE: &str = "u_rate";
pub const U_RATE_EASE: &str = "u_rateEase";
pub const U_FPS: &str = "u_fps";
fn zero(v: &i64) -> bool {
    *v == 0
}
fn no(v: &bool) -> bool {
    !*v
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClientRequest {
    #[serde(default, skip_serializing_if = "zero")]
    pub id: i64,
    pub kind: Request,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<String>,
    #[serde(default, skip_serializing_if = "no")]
    pub folders: bool,
    #[serde(default, skip_serializing_if = "no")]
    pub multiple: bool,
}
impl Default for ClientRequest {
    fn default() -> Self {
        Self {
            id: 0,
            kind: Request::default(),
            title: String::new(),
            text: String::new(),
            name: String::new(),
            types: Vec::new(),
            folders: false,
            multiple: false,
        }
    }
}
/// `serde_json` formatter matching Go `encoding/json`: Go-style float formatting
/// (`3` not `3.0`, `1e+21`, `1.5e-7`, `-0`) and HTML-safe string escaping
/// (`<`, `>`, `&`, U+2028, U+2029).
pub struct GoFormatter;

impl serde_json::ser::Formatter for GoFormatter {
    fn write_f64<W: ?Sized + std::io::Write>(&mut self, w: &mut W, f: f64) -> std::io::Result<()> {
        w.write_all(go_float(f).as_bytes())
    }
    fn write_f32<W: ?Sized + std::io::Write>(&mut self, w: &mut W, f: f32) -> std::io::Result<()> {
        w.write_all(go_float32(f).as_bytes())
    }
    fn write_string_fragment<W: ?Sized + std::io::Write>(
        &mut self,
        w: &mut W,
        frag: &str,
    ) -> std::io::Result<()> {
        let mut start = 0;
        for (i, c) in frag.char_indices() {
            let esc = match c {
                '<' => "\\u003c",
                '>' => "\\u003e",
                '&' => "\\u0026",
                '\u{2028}' => "\\u2028",
                '\u{2029}' => "\\u2029",
                _ => continue,
            };
            w.write_all(frag[start..i].as_bytes())?;
            w.write_all(esc.as_bytes())?;
            start = i + c.len_utf8();
        }
        w.write_all(frag[start..].as_bytes())
    }
}

/// Go's `strconv.AppendFloat(f, 'f' or 'e', -1, 64)` as used by `encoding/json`.
pub fn go_float(f: f64) -> String {
    if !f.is_finite() {
        return "null".into();
    }
    let abs = f.abs();
    if abs != 0.0 && !(1e-6..1e21).contains(&abs) {
        let s = format!("{f:e}");
        let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
        let exp: i32 = exp.parse().unwrap_or(0);
        if exp < 0 {
            format!("{mant}e-{}", -exp)
        } else {
            format!("{mant}e+{exp:02}")
        }
    } else {
        format!("{f}")
    }
}

/// Go's `strconv.AppendFloat(f, 'f' or 'e', -1, 32)` as used by `encoding/json`.
pub fn go_float32(f: f32) -> String {
    if !f.is_finite() {
        return "null".into();
    }
    let abs = f.abs();
    if abs != 0.0 && !(1e-6_f32..1e21_f32).contains(&abs) {
        let s = format!("{f:e}");
        let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
        let exp: i32 = exp.parse().unwrap_or(0);
        if exp < 0 {
            format!("{mant}e-{}", -exp)
        } else {
            format!("{mant}e+{exp:02}")
        }
    } else {
        format!("{f}")
    }
}

pub fn to_go_json<T: Serialize + ?Sized>(value: &T) -> Result<String, serde_json::Error> {
    let mut out = Vec::with_capacity(128);
    let mut ser = serde_json::Serializer::with_formatter(&mut out, GoFormatter);
    value.serialize(&mut ser)?;
    Ok(String::from_utf8(out).expect("GoFormatter produces valid UTF-8"))
}
pub fn combo(spec: &str) -> Result<String, String> {
    parse_combo(spec, false)
}
pub fn menu_combo(spec: &str) -> Result<String, String> {
    parse_combo(spec, true)
}
fn parse_combo(spec: &str, menu: bool) -> Result<String, String> {
    let lower = spec.to_lowercase();
    let mut parts: Vec<&str> = lower.split('+').collect();
    let n = parts.len();
    if n >= 2 && parts[n - 1].is_empty() && parts[n - 2].is_empty() {
        parts.truncate(n - 2);
        parts.push("+");
    }
    let (mut meta, mut ctrl, mut alt, mut shift) = (false, false, false, false);
    let mut key = "";
    for part in parts {
        let part = if !part.is_empty() && part.trim().is_empty() {
            "space"
        } else {
            part.trim()
        };
        match part {
            "cmd" | "command" | "meta" | "super" => meta = true,
            "ctrl" | "control" => ctrl = true,
            "alt" | "opt" | "option" => alt = true,
            "shift" => shift = true,
            "" => return Err(format!("key combo {spec:?} has an empty part")),
            _ => {
                if !key.is_empty() {
                    return Err(format!("key combo {spec:?} names two keys, {key:?} and {part:?}, besides the modifiers cmd, ctrl, alt and shift"));
                }
                key = match part {
                    "esc" => "escape",
                    "return" => "enter",
                    "spacebar" => "space",
                    "arrowup" => "up",
                    "arrowdown" => "down",
                    "arrowleft" => "left",
                    "arrowright" => "right",
                    _ => part,
                };
            }
        }
    }
    if key.is_empty() {
        return Err(format!(
            "key combo {spec:?} has no key besides its modifiers"
        ));
    }
    if menu && !meta && !ctrl && !alt && !shift {
        meta = true;
    }
    Ok(format!(
        "{}{}{}{}{}",
        if meta { "cmd+" } else { "" },
        if ctrl { "ctrl+" } else { "" },
        if alt { "alt+" } else { "" },
        if shift { "shift+" } else { "" },
        key
    ))
}
pub fn data_uri(src: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let comma = src.find(',').ok_or("malformed data URI")?;
    let meta = src.get(5..comma).ok_or("malformed data URI")?;
    let payload = &src[comma + 1..];
    if meta.ends_with(";base64") {
        return base64::engine::general_purpose::STANDARD
            .decode(payload.replace(['\r', '\n'], ""))
            .map_err(|e| e.to_string());
    }
    let mut out = Vec::with_capacity(payload.len());
    let bytes = payload.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let h = bytes.get(i + 1..i + 3).ok_or("invalid URL escape")?;
            let s = std::str::from_utf8(h).map_err(|_| "invalid URL escape")?;
            out.push(u8::from_str_radix(s, 16).map_err(|_| "invalid URL escape")?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(out)
}
