//! Byte-for-byte parity with the Go build: tests/fixtures/go was written by a
//! throwaway Go test (json.Marshal of each definition, and the prompt strings)
//! on macOS, where `here` is "this Mac".

use sb_mcp::{args, defs, gojson};
use serde_json::Value;

fn fixture(name: &str) -> String {
    let p = format!("{}/tests/fixtures/go/{name}", env!("CARGO_MANIFEST_DIR"));
    let s = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"));
    // The fixtures were made on a Mac; adapt to this machine's name for itself.
    let here = defs::here();
    s.replace("this Mac", here).replace("This Mac", &defs::here_title())
}

fn same(name: &str, got: String) {
    let want = fixture(name);
    if got != want {
        let at = got.bytes().zip(want.bytes()).position(|(a, b)| a != b).unwrap_or(got.len().min(want.len()));
        let lo = at.saturating_sub(80);
        panic!(
            "{name} differs at byte {at}:\n got: …{}…\nwant: …{}…",
            &got[lo..(at + 80).min(got.len())],
            &want[lo..(at + 80).min(want.len())]
        );
    }
}

fn list(v: Vec<Value>) -> String {
    gojson::marshal_value(&Value::Array(v))
}

#[test]
fn tool_definitions_match_go() {
    same("tool_defs.json", list(defs::tool_defs()));
    same("theme_tool_defs.json", list(defs::theme_tool_defs()));
    same("sprite_tool_defs.json", list(defs::sprite_tool_defs()));
    same("ui_tool_defs.json", list(defs::ui_tool_defs()));
    same("operator_tool_defs.json", list(defs::operator_tool_defs()));
    same("script_tool_defs.json", list(defs::script_tool_defs()));
    same("browser_tool_defs.json", list(defs::browser_tool_defs()));
    same("memory_tool_def.json", gojson::marshal_value(&defs::memory_tool_def()));
    same("tell_tool_def.json", gojson::marshal_value(&defs::tell_tool_def()));
    same("widget_tool_def.json", gojson::marshal_value(&defs::widget_tool_def()));
    same("annotate_tool_def.json", gojson::marshal_value(&defs::annotate_tool_def()));
    same("work_since_tool_def.json", gojson::marshal_value(&defs::work_since_tool_def()));
    same("report_tool_def.json", gojson::marshal_value(&defs::report_tool_def()));
    same("dispatcher_tools.json", list(defs::dispatcher_tools()));
    same("session_tools_local_op.json", list(defs::session_tools_for(true, true)));
    same("session_tools_remote.json", list(defs::session_tools_for(false, false)));
}

#[test]
fn prompts_match_go() {
    same("dispatcher_prompt.txt", defs::dispatcher_prompt());
    same("session_prompt.txt", defs::session_prompt());
    same("two_browsers_prompt.txt", defs::TWO_BROWSERS_PROMPT.to_string());
    same("browser_tool_names.txt", defs::browser_tool_names());
    same("tools_note.txt", args::tools_note(&defs::theme_tool_defs()));
}

#[test]
#[cfg(target_os = "macos")]
fn tool_hashes_match_go() {
    let got = args::tool_hashes(&defs::dispatcher_tools());
    same("tool_hashes.json", gojson::marshal(&got));
}

#[test]
fn theme_and_sprite_text_match_go() {
    use sb_core::style::export_theme;
    use sb_mcp::theme::{get_theme, theme_set};
    let set = sb_core::types::Settings { theme: "Graphite".into(), ..Default::default() };
    same("get_theme.json", get_theme(theme_set(&set)));
    let none = Default::default();
    same("get_sprite.json", sb_mcp::sprite::get_sprite(&none, &[], "").unwrap());
    let first = fixture("get_sprite_first_name.txt");
    same("get_sprite_first.json", sb_mcp::sprite::get_sprite(&none, &[], &first).unwrap());
    // sb_core::style::export_theme (core-C) against Go's bytes.
    same("export_theme_amber.json", export_theme(theme_set(&set), "Amber").unwrap());
    same("export_theme_graphite.json", export_theme(theme_set(&set), "Graphite").unwrap());
}
