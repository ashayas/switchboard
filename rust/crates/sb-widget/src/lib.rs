use anyhow::{ensure, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::OnceLock,
};
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Widget {
    #[serde(rename = "id", skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(rename = "kind")]
    pub kind: String,
    #[serde(rename = "title", skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(rename = "tone", skip_serializing_if = "String::is_empty")]
    pub tone: String,
    #[serde(rename = "table", skip_serializing_if = "Option::is_none")]
    pub table: Option<Table>,
    #[serde(rename = "progress", skip_serializing_if = "Option::is_none")]
    pub progress: Option<Progress>,
    #[serde(rename = "keyvalue", skip_serializing_if = "Option::is_none")]
    pub key_value: Option<KeyValue>,
    #[serde(rename = "chart", skip_serializing_if = "Option::is_none")]
    pub chart: Option<Chart>,
    #[serde(rename = "buttons", skip_serializing_if = "Option::is_none")]
    pub buttons: Option<Buttons>,
    #[serde(rename = "form", skip_serializing_if = "Option::is_none")]
    pub form: Option<Form>,
    #[serde(rename = "shader", skip_serializing_if = "Option::is_none")]
    pub shader: Option<Shader>,
    #[serde(rename = "image", skip_serializing_if = "Option::is_none")]
    pub image: Option<Image>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Column {
    #[serde(rename = "title")]
    pub title: String,
    #[serde(rename = "mono", skip_serializing_if = "is_default")]
    pub mono: bool,
    #[serde(rename = "align", skip_serializing_if = "String::is_empty")]
    pub align: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Row {
    #[serde(rename = "cells")]
    pub cells: Vec<String>,
    #[serde(rename = "tone", skip_serializing_if = "String::is_empty")]
    pub tone: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Table {
    #[serde(rename = "columns")]
    pub columns: Vec<Column>,
    #[serde(rename = "rows")]
    pub rows: Vec<Row>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Bar {
    #[serde(rename = "label")]
    pub label: String,
    #[serde(rename = "value")]
    pub value: f64,
    #[serde(rename = "tone", skip_serializing_if = "String::is_empty")]
    pub tone: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Progress {
    #[serde(rename = "bars")]
    pub bars: Vec<Bar>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Item {
    #[serde(rename = "key")]
    pub key: String,
    #[serde(rename = "value")]
    pub value: String,
    #[serde(rename = "tone", skip_serializing_if = "String::is_empty")]
    pub tone: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyValue {
    #[serde(rename = "items")]
    pub items: Vec<Item>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Series {
    #[serde(rename = "name")]
    pub name: String,
    #[serde(rename = "values")]
    pub values: Vec<f64>,
    #[serde(rename = "tone", skip_serializing_if = "String::is_empty")]
    pub tone: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Chart {
    #[serde(rename = "type")]
    pub typ: String,
    #[serde(rename = "labels", skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(rename = "unit", skip_serializing_if = "String::is_empty")]
    pub unit: String,
    #[serde(rename = "series")]
    pub series: Vec<Series>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Button {
    #[serde(rename = "label")]
    pub label: String,
    #[serde(rename = "tone", skip_serializing_if = "String::is_empty")]
    pub tone: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Buttons {
    #[serde(rename = "prompt", skip_serializing_if = "String::is_empty")]
    pub prompt: String,
    #[serde(rename = "buttons")]
    pub buttons: Vec<Button>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Field {
    #[serde(rename = "name")]
    pub name: String,
    #[serde(rename = "label")]
    pub label: String,
    #[serde(rename = "kind")]
    pub kind: String,
    #[serde(rename = "placeholder", skip_serializing_if = "String::is_empty")]
    pub placeholder: String,
    #[serde(rename = "default", skip_serializing_if = "String::is_empty")]
    pub default_value: String,
    #[serde(rename = "options", skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(rename = "rows", skip_serializing_if = "is_default")]
    pub rows: i32,
    #[serde(rename = "required", skip_serializing_if = "is_default")]
    pub required: bool,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Form {
    #[serde(rename = "fields")]
    pub fields: Vec<Field>,
    #[serde(rename = "submit_label", skip_serializing_if = "String::is_empty")]
    pub submit_label: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Shader {
    #[serde(rename = "frag")]
    pub frag: String,
    #[serde(rename = "uniforms", skip_serializing_if = "HashMap::is_empty")]
    pub uniforms: HashMap<String, f64>,
    #[serde(rename = "height", skip_serializing_if = "is_default")]
    pub height: f64,
    #[serde(rename = "animate", skip_serializing_if = "is_default")]
    pub animate: bool,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Image {
    #[serde(rename = "path")]
    pub path: String,
    #[serde(rename = "caption", skip_serializing_if = "String::is_empty")]
    pub caption: String,
    #[serde(rename = "max_height", skip_serializing_if = "is_default")]
    pub max_height: f64,
    #[serde(skip)]
    pub data: Vec<u8>,
    #[serde(skip)]
    pub typ: String,
    #[serde(skip)]
    pub w: i32,
    #[serde(skip)]
    pub h: i32,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Answer {
    #[serde(rename = "clicked", skip_serializing_if = "String::is_empty")]
    pub clicked: String,
    #[serde(rename = "values", skip_serializing_if = "HashMap::is_empty")]
    pub values: HashMap<String, String>,
}
fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    v == &T::default()
}
pub const MAX_IDS: usize = 50;
pub const MAX_ROWS: usize = 500;
pub const MAX_COLS: usize = 12;
pub const MAX_POINTS: usize = 200;
pub const MAX_SERIES: usize = 2;
pub const MAX_FIELDS: usize = 12;
pub const MAX_BUTTONS: usize = 6;
pub const MAX_BARS: usize = 12;
pub const MAX_ITEMS: usize = 50;
pub const MAX_OPTIONS: usize = 20;
pub const MAX_UNIFORM: usize = 16;
pub const MAX_IMAGE_BYTES: usize = 10 << 20;
pub const MAX_IMAGES_BYTES: usize = 64 << 20;
pub const MIN_IMAGE_H: f64 = 40.;
pub const MAX_IMAGE_H: f64 = 2000.;
pub const MIN_SHADER_H: f64 = 40.;
pub const MAX_SHADER_H: f64 = 600.;
pub const KINDS: &[&str] = &[
    "table", "progress", "keyvalue", "chart", "buttons", "form", "shader", "image",
];
fn clip(s: &mut String, n: usize) {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() > n {
        let mut out: String = chars[..n.saturating_sub(1)].iter().collect();
        out.push('…');
        *s = out;
    }
}
fn id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z0-9_-]{1,40}$").unwrap())
}
fn field_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9_]{1,40}$").unwrap())
}
fn uniform_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]{0,39}$").unwrap())
}
fn event_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?s)<switchboard-widget id="([a-z0-9_-]{1,40})" kind="([a-z]+)">(.*?)</switchboard-widget>"#,
        )
        .unwrap()
    })
}
fn megabytes(n: usize) -> String {
    format!("{:.1} MB", n as f64 / (1u64 << 20) as f64)
}
fn tone(where_label: &str, t: &str) -> Result<()> {
    ensure!(
        ["", "neutral", "good", "warn", "bad"].contains(&t),
        "{where_label}: tone {t:?} is not one of neutral, good, warn, bad"
    );
    Ok(())
}
pub fn parse(args: &serde_json::Value) -> Result<Widget> {
    let raw = serde_json::to_vec(args)?;
    ensure!(
        raw.len() <= 64 << 10,
        "the widget is {} KB; the limit is 64 KB",
        raw.len() >> 10
    );
    let mut w: Widget = serde_json::from_slice(&raw)
        .map_err(|e| anyhow::anyhow!("the widget does not match the schema: {e}"))?;
    w.check()?;
    Ok(w)
}
impl Widget {
    pub fn interactive(&self) -> bool {
        self.kind == "buttons" || self.kind == "form"
    }
    pub fn check(&mut self) -> Result<()> {
        ensure!(
            self.id.is_empty() || id_re().is_match(&self.id),
            "id {:?} must be 1 to 40 of a-z, 0-9, _ and -",
            self.id
        );
        ensure!(
            KINDS.contains(&self.kind.as_str()),
            "kind {:?} is not one of {}",
            self.kind,
            KINDS.join(", ")
        );
        ensure!(
            self.title.chars().count() <= 120,
            "title is longer than 120 characters"
        );
        tone("widget", &self.tone)?;
        let kind = self.kind.clone();
        match kind.as_str() {
            "table" => {
                let t = self
                    .table
                    .as_mut()
                    .ok_or_else(|| anyhow::anyhow!("kind {kind} needs a {kind} object"))?;
                ensure!(
                    !t.columns.is_empty() && t.columns.len() <= MAX_COLS,
                    "table: needs 1 to {MAX_COLS} columns, got {}",
                    t.columns.len()
                );
                ensure!(
                    t.rows.len() <= MAX_ROWS,
                    "table: {} rows; the limit is {MAX_ROWS}",
                    t.rows.len()
                );
                for (i, c) in t.columns.iter_mut().enumerate() {
                    clip(&mut c.title, 200);
                    ensure!(
                        ["", "left", "right"].contains(&c.align.as_str()),
                        "table: column {} align {:?} is not left or right",
                        i + 1,
                        c.align
                    )
                }
                for (i, r) in t.rows.iter_mut().enumerate() {
                    ensure!(
                        r.cells.len() <= t.columns.len(),
                        "table: row {} has {} cells for {} columns",
                        i + 1,
                        r.cells.len(),
                        t.columns.len()
                    );
                    tone(&format!("table row {}", i + 1), &r.tone)?;
                    r.cells.resize(t.columns.len(), String::new());
                    for c in &mut r.cells {
                        clip(c, 200)
                    }
                }
            }
            "progress" => {
                let p = self
                    .progress
                    .as_mut()
                    .ok_or_else(|| anyhow::anyhow!("kind {kind} needs a {kind} object"))?;
                ensure!(
                    !p.bars.is_empty() && p.bars.len() <= MAX_BARS,
                    "progress: needs 1 to {MAX_BARS} bars, got {}",
                    p.bars.len()
                );
                for (i, b) in p.bars.iter_mut().enumerate() {
                    ensure!(
                        (0. ..=1.).contains(&b.value),
                        "progress: bar {} value {} is outside 0 to 1",
                        i + 1,
                        b.value
                    );
                    tone(&format!("progress bar {}", i + 1), &b.tone)?;
                    clip(&mut b.label, 200)
                }
            }
            "keyvalue" => {
                let k = self
                    .key_value
                    .as_mut()
                    .ok_or_else(|| anyhow::anyhow!("kind {kind} needs a {kind} object"))?;
                ensure!(
                    !k.items.is_empty() && k.items.len() <= MAX_ITEMS,
                    "keyvalue: needs 1 to {MAX_ITEMS} items, got {}",
                    k.items.len()
                );
                for (i, it) in k.items.iter_mut().enumerate() {
                    tone(&format!("keyvalue item {}", i + 1), &it.tone)?;
                    clip(&mut it.key, 200);
                    clip(&mut it.value, 200)
                }
            }
            "chart" => {
                let c = self
                    .chart
                    .as_mut()
                    .ok_or_else(|| anyhow::anyhow!("kind {kind} needs a {kind} object"))?;
                ensure!(
                    ["bar", "line"].contains(&c.typ.as_str()),
                    "chart: type {:?} is not bar or line",
                    c.typ
                );
                ensure!(
                    !c.series.is_empty() && c.series.len() <= MAX_SERIES,
                    "chart: needs 1 to {MAX_SERIES} series, got {}",
                    c.series.len()
                );
                ensure!(
                    c.labels.len() <= MAX_POINTS,
                    "chart: {} labels; the limit is {MAX_POINTS}",
                    c.labels.len()
                );
                let n = c.series[0].values.len();
                for (i, s) in c.series.iter_mut().enumerate() {
                    ensure!(
                        !s.values.is_empty() && s.values.len() <= MAX_POINTS,
                        "chart: series {} needs 1 to {MAX_POINTS} values, got {}",
                        i + 1,
                        s.values.len()
                    );
                    ensure!(
                        s.values.len() == n,
                        "chart: every series needs the same number of values"
                    );
                    tone(&format!("chart series {}", i + 1), &s.tone)?;
                    clip(&mut s.name, 40)
                }
                ensure!(
                    c.labels.is_empty() || c.labels.len() == n,
                    "chart: {} labels for {n} values",
                    c.labels.len()
                );
                for l in &mut c.labels {
                    clip(l, 40)
                }
                clip(&mut c.unit, 40)
            }
            "buttons" => {
                let b = self
                    .buttons
                    .as_mut()
                    .ok_or_else(|| anyhow::anyhow!("kind {kind} needs a {kind} object"))?;
                ensure!(
                    !b.buttons.is_empty() && b.buttons.len() <= MAX_BUTTONS,
                    "buttons: needs 1 to {MAX_BUTTONS} buttons, got {}",
                    b.buttons.len()
                );
                let mut seen = HashSet::new();
                for (i, x) in b.buttons.iter_mut().enumerate() {
                    let l = x.label.trim().to_owned();
                    ensure!(
                        !l.is_empty() && l.chars().count() <= 40,
                        "buttons: button {} label must be 1 to 40 characters",
                        i + 1
                    );
                    ensure!(
                        seen.insert(l.clone()),
                        "buttons: two buttons are labeled {l:?}"
                    );
                    tone(&format!("button {}", i + 1), &x.tone)?;
                    x.label = l;
                }
                clip(&mut b.prompt, 200)
            }
            "form" => {
                let f = self
                    .form
                    .as_mut()
                    .ok_or_else(|| anyhow::anyhow!("kind {kind} needs a {kind} object"))?;
                ensure!(
                    !f.fields.is_empty() && f.fields.len() <= MAX_FIELDS,
                    "form: needs 1 to {MAX_FIELDS} fields, got {}",
                    f.fields.len()
                );
                ensure!(
                    f.submit_label.chars().count() <= 40,
                    "form: submit_label is longer than 40 characters"
                );
                let mut seen = HashSet::new();
                for (i, x) in f.fields.iter_mut().enumerate() {
                    ensure!(
                        field_name_re().is_match(&x.name),
                        "form: field {} name {:?} must be 1 to 40 of letters, digits and _",
                        i + 1,
                        x.name
                    );
                    ensure!(
                        seen.insert(x.name.clone()),
                        "form: two fields are named {:?}",
                        x.name
                    );
                    clip(&mut x.label, 200);
                    clip(&mut x.placeholder, 200);
                    match x.kind.as_str() {
                        "text" | "textarea" => {
                            ensure!(
                                x.options.is_empty(),
                                "form: field {} is {} and cannot have options",
                                x.name,
                                x.kind
                            );
                            if x.rows == 0 {
                                x.rows = 3
                            }
                            x.rows = x.rows.clamp(2, 10)
                        }
                        "choice" => {
                            ensure!(
                                !x.options.is_empty() && x.options.len() <= MAX_OPTIONS,
                                "form: field {} needs 1 to {MAX_OPTIONS} options",
                                x.name
                            );
                            for o in &mut x.options {
                                clip(o, 40)
                            }
                            ensure!(
                                x.default_value.is_empty() || x.options.contains(&x.default_value),
                                "form: field {} default {:?} is not one of its options",
                                x.name,
                                x.default_value
                            )
                        }
                        _ => anyhow::bail!(
                            "form: field {} kind {:?} is not text, textarea or choice",
                            x.name,
                            x.kind
                        ),
                    }
                }
            }
            "shader" => {
                let s = self
                    .shader
                    .as_mut()
                    .ok_or_else(|| anyhow::anyhow!("kind {kind} needs a {kind} object"))?;
                ensure!(!s.frag.trim().is_empty(), "shader: frag is empty");
                ensure!(
                    s.frag.len() <= 16 << 10,
                    "shader: frag is {} bytes; the limit is {}",
                    s.frag.len(),
                    16 << 10
                );
                ensure!(
                    !s.frag
                        .split(['\n', '\r'])
                        .any(|l| l.trim_start().starts_with('#')),
                    "shader: frag has a line that starts with #; preprocessor lines are not allowed, so use const and functions instead of #define"
                );
                ensure!(
                    s.uniforms.len() <= MAX_UNIFORM,
                    "shader: {} uniforms; the limit is {MAX_UNIFORM}",
                    s.uniforms.len()
                );
                for k in s.uniforms.keys() {
                    ensure!(
                        uniform_name_re().is_match(k),
                        "shader: uniform {k:?} must be a GLSL name of up to 40 letters, digits and _, not starting with a digit"
                    );
                    ensure!(
                        !k.starts_with("u_") && !k.starts_with("gl_"),
                        "shader: uniform {k:?} uses a reserved prefix, u_ or gl_"
                    );
                }
                if s.height == 0. {
                    s.height = 200.
                }
                ensure!(
                    (MIN_SHADER_H..=MAX_SHADER_H).contains(&s.height),
                    "shader: height {} is outside {} to {}",
                    s.height,
                    MIN_SHADER_H as i32,
                    MAX_SHADER_H as i32
                )
            }
            "image" => {
                let i = self
                    .image
                    .as_mut()
                    .ok_or_else(|| anyhow::anyhow!("kind {kind} needs a {kind} object"))?;
                ensure!(!i.path.trim().is_empty(), "image: path is empty");
                ensure!(
                    Path::new(&i.path).is_absolute(),
                    "image: path {:?} is not absolute",
                    i.path
                );
                if i.max_height == 0. {
                    i.max_height = 480.
                }
                ensure!(
                    (MIN_IMAGE_H..=MAX_IMAGE_H).contains(&i.max_height),
                    "image: max_height {} is outside {} to {}",
                    i.max_height,
                    MIN_IMAGE_H as i32,
                    MAX_IMAGE_H as i32
                );
                clip(&mut i.caption, 200)
            }
            _ => {}
        }
        Ok(())
    }
}
impl Image {
    pub fn read(&mut self) -> Result<()> {
        let st = std::fs::metadata(&self.path).map_err(|e| anyhow::anyhow!("image: {e}"))?;
        ensure!(!st.is_dir(), "image: {} is a folder", self.path);
        ensure!(
            st.len() <= MAX_IMAGE_BYTES as u64,
            "image: {} is {}; images up to {} can be shown",
            self.path,
            megabytes(st.len() as usize),
            megabytes(MAX_IMAGE_BYTES)
        );
        let data = std::fs::read(&self.path).map_err(|e| anyhow::anyhow!("image: {e}"))?;
        let path = self.path.clone();
        self.load(data)
            .map_err(|e| anyhow::anyhow!("image: {path} {e}"))
    }
    pub fn load(&mut self, data: Vec<u8>) -> Result<()> {
        ensure!(
            data.len() <= MAX_IMAGE_BYTES,
            "is {}; images up to {} can be shown",
            megabytes(data.len()),
            megabytes(MAX_IMAGE_BYTES)
        );
        let format = image::guess_format(&data)
            .map_err(|_| anyhow::anyhow!("is not a PNG, JPEG, GIF or WebP image"))?;
        let typ = match format {
            image::ImageFormat::Png => "image/png",
            image::ImageFormat::Jpeg => "image/jpeg",
            image::ImageFormat::Gif => "image/gif",
            image::ImageFormat::WebP => "image/webp",
            _ => anyhow::bail!("is not a PNG, JPEG, GIF or WebP image"),
        };
        let (w, h) = image::ImageReader::with_format(std::io::Cursor::new(&data), format)
            .into_dimensions()
            .map_err(|_| anyhow::anyhow!("could not be read as an image"))?;
        ensure!(w > 0 && h > 0, "could not be read as an image");
        ensure!(
            (w as u64 * h as u64) <= 64 << 20,
            "is {w}x{h}; images up to 64 megapixels can be shown"
        );
        self.data = data;
        self.typ = typ.into();
        self.w = w as i32;
        self.h = h as i32;
        Ok(())
    }
}
pub fn event(w: &Widget, ans: &Answer) -> String {
    format!(
        "<switchboard-widget id=\"{}\" kind=\"{}\">{}</switchboard-widget>",
        w.id,
        w.kind,
        serde_json::to_string(ans).unwrap_or_default()
    )
}
#[derive(Clone, Debug)]
pub struct Reply {
    pub id: String,
    pub answer: Answer,
}
pub fn replies(text: &str) -> (Vec<Reply>, String) {
    let re = event_re();
    let out = re
        .captures_iter(text)
        .filter_map(|c| {
            serde_json::from_str(&c[3]).ok().map(|answer| Reply {
                id: c[1].into(),
                answer,
            })
        })
        .collect();
    (out, re.replace_all(text, "").trim().into())
}
pub fn event_label(text: &str) -> String {
    let (r, _) = replies(text);
    match r.first() {
        None => text.into(),
        Some(r) if !r.answer.clicked.is_empty() => format!("Clicked “{}”", r.answer.clicked),
        _ => "Submitted a form".into(),
    }
}
pub fn tool_result(text: &str) -> Option<String> {
    for v in ["shown ", "updated "] {
        if let Some(s) = text.trim().strip_prefix(v) {
            if id_re().is_match(s) {
                return Some(s.into());
            }
        }
    }
    None
}
