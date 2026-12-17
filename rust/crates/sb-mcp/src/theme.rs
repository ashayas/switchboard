//! theme_tools.go: the get/save/export/import_theme tools' text. Theme
//! building, theme files and looks live in `sb_core::style` (core-C claimed
//! those pure parts for the gallery); this module adds what only the tools say.

use crate::gojson;
use crate::ui_tools::update_settings;
use sb_core::hub::Hub;
use sb_core::style::{build_theme, export_theme, parse_theme_file, token_roles, ThemeDef, ThemeSet};
use sb_core::types::Settings;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// A `ThemeSet` view of the settings.
pub fn theme_set(s: &Settings) -> ThemeSet<'_> {
    ThemeSet { theme: &s.theme, themes: &s.themes, looks: &s.theme_looks }
}

/// What token `k` paints, or "" for an unknown token.
pub fn token_role(k: &str) -> &'static str {
    token_roles().get(k).copied().unwrap_or("")
}

/// The `get_theme` tool's text.
pub fn get_theme(set: ThemeSet) -> String {
    let cur = set.tokens(set.theme);
    let tokens: Vec<Value> = token_roles()
        .iter()
        .map(|(k, paints)| json!({"token": k, "color": cur.get(*k).cloned().unwrap_or_default(), "paints": paints}))
        .collect();
    gojson::marshal_value_indent(&json!({"current": set.theme, "themes": set.names(), "tokens": tokens}))
}

/// Go `saveTheme`'s settings change: store the theme and switch to it.
pub fn apply_theme(s: &mut Settings, t: &ThemeDef) {
    s.themes.insert(t.name.clone(), t.tokens.clone());
    if t.look.background.is_none() && t.look.effects.is_none() {
        s.theme_looks.remove(&t.name);
    } else {
        s.theme_looks.insert(t.name.clone(), t.look.clone());
    }
    s.theme = t.name.clone();
}

/// The theme argument of import_theme as bytes: a JSON string or an object.
pub fn import_arg(v: Option<&Value>) -> Result<Vec<u8>, String> {
    match v {
        Some(Value::String(s)) => Ok(s.clone().into_bytes()),
        Some(o @ Value::Object(_)) => Ok(gojson::marshal_value(o).into_bytes()),
        _ => Err("theme is required: the JSON from export_theme".into()),
    }
}

/// Go `shareFileName`.
pub fn share_file_name(title: &str) -> String {
    let name: String = title.chars().map(|r| if "/\\:*?\"<>|".contains(r) || r < ' ' { '-' } else { r }).collect();
    name + ".json"
}

pub fn saved_text(name: &str) -> String {
    format!("Saved {name} and switched to it. It is in Settings with the other themes.")
}

pub fn imported_text(name: &str) -> String {
    format!("Imported {name} and switched to it. It is in Settings with the other themes.")
}

/// Go `saveTheme(h, t)`.
pub fn save_theme(hub: &Arc<Hub>, t: &ThemeDef) {
    update_settings(hub, false, |s| apply_theme(s, t));
}

/// Go `mcpServer.themeCall`.
pub fn theme_call(hub: &Arc<Hub>, name: &str, args: &Map<String, Value>) -> Result<String, String> {
    let set = hub.settings();
    match name {
        "get_theme" => Ok(get_theme(theme_set(&set))),
        "save_theme" => {
            let title = args.get("name").and_then(Value::as_str).unwrap_or("");
            let base = args.get("base").and_then(Value::as_str).unwrap_or("");
            let empty = Map::new();
            let colors = args.get("colors").and_then(Value::as_object).unwrap_or(&empty);
            let t = build_theme(theme_set(&set), title, base, colors, args.get("background"), args.get("effects"))?;
            save_theme(hub, &t);
            Ok(saved_text(&t.name))
        }
        "export_theme" => {
            let mut title = args.get("name").and_then(Value::as_str).unwrap_or("").trim();
            if title.is_empty() {
                title = &set.theme;
            }
            export_theme(theme_set(&set), title)
        }
        "import_theme" => {
            let data = import_arg(args.get("theme"))?;
            let t = parse_theme_file(theme_set(&set), &data)?;
            save_theme(hub, &t);
            Ok(imported_text(&t.name))
        }
        _ => Err(format!("unknown tool {name}")),
    }
}
