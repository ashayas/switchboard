//! Terminal row decoding, independent of the UI's eventual color representation.
use crate::inflate::Props;
use serde_json::Value;
use std::collections::BTreeMap;
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct TermRun {
    pub x: i32,
    pub text: String,
    pub cells: i32,
    pub fg: Value,
    pub bg: Value,
    pub under_color: Value,
    pub bold: bool,
    pub italic: bool,
    pub under: bool,
    pub strike: bool,
    pub faint: bool,
    pub under_style: String,
}
pub fn decode_lines(props: &Props) -> BTreeMap<i32, Vec<TermRun>> {
    let mut lines = BTreeMap::new();
    for (key, value) in props {
        let Some(y) = key.strip_prefix("line:").and_then(|y| y.parse().ok()) else {
            continue;
        };
        let runs = value
            .as_array()
            .map(|runs| {
                runs.iter()
                    .map(|v| TermRun {
                        x: v["x"].as_f64().unwrap_or(0.) as i32,
                        text: v["t"].as_str().unwrap_or("").into(),
                        cells: v["w"].as_f64().unwrap_or(0.) as i32,
                        fg: v["f"].clone(),
                        bg: v["b"].clone(),
                        under_color: v["uc"].clone(),
                        bold: v["bo"].as_bool().unwrap_or(false),
                        italic: v["it"].as_bool().unwrap_or(false),
                        under: v["u"].as_bool().unwrap_or(false),
                        strike: v["s"].as_bool().unwrap_or(false),
                        faint: v["fa"].as_bool().unwrap_or(false),
                        under_style: v["us"].as_str().unwrap_or("").into(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        lines.insert(y, runs);
    }
    lines
}
