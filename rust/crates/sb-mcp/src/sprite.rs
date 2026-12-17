//! sprite_tools.go: the get/save/import/export/delete_sprite tools' text.
//! Validation and the file format live in `sb_core::sprite` (core-C claimed
//! those pure parts); this module builds what the tools return.

use crate::defs::BUSY_FRAME_MS;
use crate::gojson;
use crate::theme::token_role;
use crate::ui_tools::update_settings;
use sb_core::hub::Hub;
use sb_core::sprite::{
    build_sprite, builtin_sprite, export_sprite, parse_sprite_file, sprite_ink, sprite_named,
    sprite_names, sprite_text, sprites_on, without_name, SpriteDef, MAX_SPRITE_FRAMES, SPRITE_H,
    SPRITE_LETTERS, SPRITE_W,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// `get_sprite`. With a name, that sprite's frames; without, the guide.
pub fn get_sprite(custom: &BTreeMap<String, SpriteDef>, off: &[String], title: &str) -> Result<String, String> {
    let title = title.trim();
    if !title.is_empty() {
        let (sp, ok) = sprite_named(custom, title);
        if !ok {
            return Err(format!("no sprite called {title}"));
        }
        let frames: Vec<Value> = (0..sp.frames)
            .map(|i| {
                let rows = sprite_text(&sp, i);
                if rows.is_empty() {
                    Value::Null
                } else {
                    json!(rows)
                }
            })
            .collect();
        return Ok(gojson::marshal_value_indent(&json!({"name": title, "still": sp.still, "frames": frames})));
    }
    let palette: Vec<Value> = SPRITE_LETTERS
        .bytes()
        .map(|ch| {
            let tok = sprite_ink(ch).unwrap_or("");
            json!({"char": (ch as char).to_string(), "token": tok, "paints": token_role(tok)})
        })
        .collect();
    let on = sprites_on(custom, off);
    let list: Vec<Value> = sprite_names(custom)
        .into_iter()
        .map(|n| json!({"name": n, "builtin": builtin_sprite(&n).is_some(), "on": on.contains(&n)}))
        .collect();
    Ok(gojson::marshal_value_indent(&json!({
        "width": SPRITE_W, "height": SPRITE_H, "maxFrames": MAX_SPRITE_FRAMES, "frameMs": BUSY_FRAME_MS,
        "transparent": " ", "palette": palette, "sprites": list,
    })))
}

/// The sprite argument of import_sprite as bytes: a JSON string or an object.
pub fn import_arg(v: Option<&Value>) -> Result<Vec<u8>, String> {
    match v {
        Some(Value::String(s)) => Ok(s.clone().into_bytes()),
        Some(o @ Value::Object(_)) => Ok(gojson::marshal_value(o).into_bytes()),
        _ => Err("sprite is required: the JSON from export_sprite".into()),
    }
}

/// Checks delete_sprite's target: only a custom sprite can go.
pub fn check_delete(custom: &BTreeMap<String, SpriteDef>, title: &str) -> Result<(), String> {
    if builtin_sprite(title).is_some() {
        return Err(format!("{title} is a built-in sprite; the user can turn it off in Settings"));
    }
    if !custom.contains_key(title) {
        return Err(format!("no custom sprite called {title}"));
    }
    Ok(())
}

pub fn saved_text(title: &str) -> String {
    format!("Saved {title} and turned it on. Working sessions pick it at random with the other sprites that are on.")
}

pub fn imported_text(title: &str) -> String {
    format!("Imported {title} and turned it on.")
}

pub fn deleted_text(title: &str) -> String {
    format!("Deleted {title}.")
}

/// Go `saveSprite(h, title, def)`.
pub fn save_sprite(hub: &Arc<Hub>, title: &str, def: SpriteDef) {
    update_settings(hub, false, |s| {
        s.sprites.insert(title.to_string(), def);
        s.sprites_off = without_name(&s.sprites_off, title);
    });
}

/// Go `mcpServer.spriteCall`.
pub fn sprite_call(hub: &Arc<Hub>, name: &str, args: &Map<String, Value>) -> Result<String, String> {
    let set = hub.settings();
    let title = args.get("name").and_then(Value::as_str).unwrap_or("").trim();
    match name {
        "get_sprite" => get_sprite(&set.sprites, &set.sprites_off, title),
        "save_sprite" => {
            let empty = Vec::new();
            let raw = args.get("frames").and_then(Value::as_array).unwrap_or(&empty);
            let (title, def) = build_sprite(title, raw, args.get("still"))?;
            save_sprite(hub, &title, def);
            Ok(saved_text(&title))
        }
        "export_sprite" => export_sprite(&set.sprites, title),
        "import_sprite" => {
            let data = import_arg(args.get("sprite"))?;
            let (title, def) = parse_sprite_file(&data)?;
            save_sprite(hub, &title, def);
            Ok(imported_text(&title))
        }
        "delete_sprite" => {
            check_delete(&set.sprites, title)?;
            let t = title.to_string();
            update_settings(hub, false, |s| {
                s.sprites.remove(&t);
                s.sprites_off = without_name(&s.sprites_off, &t);
            });
            Ok(deleted_text(title))
        }
        _ => Err(format!("unknown tool {name}")),
    }
}
