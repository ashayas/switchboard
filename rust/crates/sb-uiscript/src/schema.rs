use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, sync::LazyLock};

pub const MAX_BYTES: usize = 64 << 10;
pub const MAX_INTERFACES: usize = 20;
pub const DEFAULT_NAME: &str = "Default";

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Interface {
    pub name: String,
    /// None is a Go nil map (JSON null); Some(empty) is JSON {}.
    pub slots: Option<BTreeMap<String, Option<Node>>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Node {
    pub r#type: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub props: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kids: Vec<Option<Node>>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub each: String,
    #[serde(rename = "as", skip_serializing_if = "String::is_empty")]
    pub r#as: String,
    #[serde(rename = "if", skip_serializing_if = "String::is_empty")]
    pub r#if: String,
    #[serde(rename = "onClick", skip_serializing_if = "Option::is_none")]
    pub on_click: Option<Action>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Action {
    pub action: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub session: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub goal: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub command: String,
}

/// Column itself has no JSON tags in Go; its direct wire keys are capitalized.
/// The lowercase objects in table props are decoded by `columns` instead.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Column {
    #[serde(alias = "title")]
    pub title: String,
    #[serde(alias = "width")]
    pub width: f64,
    #[serde(alias = "weight")]
    pub weight: f64,
    #[serde(alias = "align")]
    pub align: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(i32)]
pub enum Kind {
    #[default]
    Str,
    Num,
    Money,
    Bool,
    List,
    Obj,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Field {
    pub kind: Kind,
    pub item: Option<Box<Field>>,
    pub fields: BTreeMap<String, Field>,
}
impl Field {
    pub fn scalar(kind: Kind) -> Self {
        Self {
            kind,
            ..Self::default()
        }
    }
    pub fn object(fields: impl IntoIterator<Item = (impl Into<String>, Field)>) -> Self {
        Self {
            kind: Kind::Obj,
            fields: fields.into_iter().map(|(k, v)| (k.into(), v)).collect(),
            item: None,
        }
    }
    pub fn list(item: Field) -> Self {
        Self {
            kind: Kind::List,
            item: Some(Box::new(item)),
            fields: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum PropKind {
    Num,
    Bool,
    Colour,
    Text,
    Align,
    Anchor,
    Columns,
    Fraction,
    DataURI,
    TableColumns,
}

pub const ARG_NONE: i32 = 0;
pub const ARG_SESSION: i32 = 1;
pub const ARG_GOAL: i32 = 2;
pub const ARG_COMMAND: i32 = 3;

fn set(keys: &[&'static str]) -> BTreeMap<&'static str, bool> {
    keys.iter().map(|k| (*k, true)).collect()
}
pub static SLOTS: LazyLock<BTreeMap<&'static str, bool>> =
    LazyLock::new(|| set(&["header", "board", "tile", "railRow", "empty"]));
pub static SESSION_SLOTS: LazyLock<BTreeMap<&'static str, bool>> =
    LazyLock::new(|| set(&["tile", "railRow"]));
pub static CONTAINERS: LazyLock<BTreeMap<&'static str, bool>> = LazyLock::new(|| {
    set(&[
        "panel", "vstack", "hstack", "grid", "scroll", "glass", "table",
    ])
});
pub static TEXT_TYPES: LazyLock<BTreeMap<&'static str, bool>> =
    LazyLock::new(|| set(&["label", "richtext", "button"]));
pub static NATIVE_TYPES: LazyLock<BTreeMap<&'static str, bool>> = LazyLock::new(|| {
    set(&[
        "panel", "vstack", "hstack", "grid", "scroll", "label", "richtext", "progress", "button",
        "glass", "image", "table",
    ])
});
pub static COMPONENTS: LazyLock<BTreeMap<&'static str, bool>> = LazyLock::new(|| {
    set(&[
        "sb.tile",
        "sb.sprite",
        "sb.activity",
        "sb.stateDot",
        "sb.inbox",
        "sb.limits",
        "sb.goals",
    ])
});
pub static COMPONENT_NEEDS_SESSION: LazyLock<BTreeMap<&'static str, bool>> =
    LazyLock::new(|| set(&["sb.tile", "sb.sprite", "sb.activity", "sb.stateDot"]));
pub static ALIGNS: LazyLock<BTreeMap<&'static str, bool>> =
    LazyLock::new(|| set(&["start", "center", "end", "stretch"]));
pub static ANCHORS: LazyLock<BTreeMap<&'static str, bool>> =
    LazyLock::new(|| set(&["fill", "center", "top", "bottom", "left", "right"]));
pub static COMMON_PROPS: LazyLock<BTreeMap<&'static str, PropKind>> = LazyLock::new(|| {
    BTreeMap::from([
        ("width", PropKind::Num),
        ("height", PropKind::Num),
        ("fill", PropKind::Num),
        ("pad", PropKind::Num),
        ("gap", PropKind::Num),
        ("align", PropKind::Align),
        ("anchor", PropKind::Anchor),
        ("bg", PropKind::Colour),
        ("color", PropKind::Colour),
        ("border", PropKind::Colour),
        ("borderWidth", PropKind::Num),
        ("radius", PropKind::Num),
        ("fontSize", PropKind::Num),
        ("weight", PropKind::Num),
        ("mono", PropKind::Bool),
        ("tip", PropKind::Text),
    ])
});
pub static SIZE_PROPS: LazyLock<BTreeMap<&'static str, PropKind>> = LazyLock::new(|| {
    BTreeMap::from([
        ("width", PropKind::Num),
        ("height", PropKind::Num),
        ("fill", PropKind::Num),
        ("anchor", PropKind::Anchor),
    ])
});
pub static TYPE_PROPS: LazyLock<BTreeMap<&'static str, BTreeMap<&'static str, PropKind>>> =
    LazyLock::new(|| {
        BTreeMap::from([
            ("grid", BTreeMap::from([("columns", PropKind::Columns)])),
            ("progress", BTreeMap::from([("value", PropKind::Fraction)])),
            ("image", BTreeMap::from([("src", PropKind::DataURI)])),
            (
                "table",
                BTreeMap::from([
                    ("columns", PropKind::TableColumns),
                    ("header", PropKind::Bool),
                    ("rowHeight", PropKind::Num),
                ]),
            ),
        ])
    });
pub static ACTIONS: LazyLock<BTreeMap<&'static str, i32>> = LazyLock::new(|| {
    BTreeMap::from([
        ("open_session", ARG_SESSION),
        ("new_session", ARG_NONE),
        ("focus_input", ARG_NONE),
        ("open_palette", ARG_NONE),
        ("next_waiting", ARG_NONE),
        ("show_board", ARG_NONE),
        ("open_settings", ARG_NONE),
        ("allow", ARG_SESSION),
        ("deny", ARG_SESSION),
        ("always", ARG_SESSION),
        ("interrupt", ARG_SESSION),
        ("filter_goal", ARG_GOAL),
        ("clear_filter", ARG_NONE),
        ("stop_session", ARG_SESSION),
        ("remove_session", ARG_SESSION),
        ("mark_goal_done", ARG_GOAL),
        ("open_archive", ARG_NONE),
        ("run_command", ARG_COMMAND),
    ])
});
pub static IDENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").expect("constant regex"));
pub static PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)*$").expect("constant regex")
});
pub static HEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^#[0-9a-fA-F]{6}$").expect("constant regex"));
pub static TOK_REF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\$[A-Za-z][A-Za-z0-9]*$").expect("constant regex"));

pub static SESSION_FIELD: LazyLock<Field> = LazyLock::new(|| {
    use Kind::*;
    Field::object(
        [
            ("id", Str),
            ("title", Str),
            ("agent", Str),
            ("goal", Str),
            ("goalDone", Bool),
            ("folder", Str),
            ("branch", Str),
            ("state", Str),
            ("activity", Str),
            ("cost", Money),
            ("waiting", Str),
            ("queued", Num),
            ("lastReply", Str),
            ("elapsed", Num),
            ("selected", Bool),
            ("key", Num),
            ("host", Str),
            ("hostState", Str),
        ]
        .map(|(k, v)| (k, Field::scalar(v))),
    )
});
pub static ROOT_FIELD: LazyLock<Field> = LazyLock::new(|| {
    use Kind::*;
    let scalar_object =
        |pairs: &[(&str, Kind)]| Field::object(pairs.iter().map(|(k, v)| (*k, Field::scalar(*v))));
    let sessions = Field::list(SESSION_FIELD.clone());
    Field::object([
        ("sessions", sessions.clone()),
        (
            "groups",
            Field::object(
                ["need", "work", "bg", "wait", "fail", "int", "done", "idle"]
                    .map(|k| (k, sessions.clone())),
            ),
        ),
        (
            "goals",
            Field::list(Field::object([
                ("name", Field::scalar(Str)),
                ("done", Field::scalar(Bool)),
                ("sessions", sessions),
            ])),
        ),
        (
            "totals",
            scalar_object(&[
                ("need", Num),
                ("work", Num),
                ("done", Num),
                ("archived", Num),
                ("spent", Money),
                ("spentKnown", Bool),
                ("spentPartial", Bool),
            ]),
        ),
        (
            "load",
            scalar_object(&[
                ("overloaded", Bool),
                ("load", Num),
                ("cores", Num),
                ("freeMemory", Num),
            ]),
        ),
        (
            "limits",
            Field::list(scalar_object(&[
                ("provider", Str),
                ("account", Str),
                ("name", Str),
                ("five", Num),
                ("week", Num),
                ("hasFive", Bool),
                ("hasWeek", Bool),
                ("fiveResets", Str),
                ("weekResets", Str),
            ])),
        ),
        (
            "update",
            scalar_object(&[("ready", Bool), ("version", Str)]),
        ),
        (
            "view",
            scalar_object(&[
                ("columns", Num),
                ("width", Num),
                ("goal", Str),
                ("project", Str),
            ]),
        ),
    ])
});
