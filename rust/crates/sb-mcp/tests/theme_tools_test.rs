//! Port of theme_tools_test.go (all 4 tests).

mod common;

use common::{args, settled_dir};
use sb_core::hub::Hub;
use sb_core::style::{export_theme, parse_theme_file, token_roles, BUILTIN_THEMES};
use sb_core::types::{Settings, ThemeBackground, ThemeEffects, ThemeLook};
use sb_mcp::hub::HubMcp;
use sb_mcp::theme::theme_set;
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn test_the_dispatcher_saves_a_custom_theme_that_survives_a_restart() {
    let default_set = Settings::defaults();
    for &name in &BUILTIN_THEMES {
        let toks = theme_set(&default_set).tokens(name);
        for &k in token_roles().keys() {
            assert!(!toks.get(k).map(String::as_str).unwrap_or("").is_empty(), "built-in {name} has no {k}");
        }
    }
    let td = settled_dir();
    let path = td.path().join("state.json");
    let path_str = path.to_string_lossy().to_string();
    let h = Hub::new(BTreeMap::new(), &path_str);
    let m = HubMcp::for_hub(&h);

    assert!(m.call("save_theme", args(json!({"name": "Paper", "colors": {}}))).is_err());
    let err = m.call("save_theme", args(json!({"name": "Magrathea", "colors": {"bg": "#ZZZ", "glow": "#ffffff"}}))).unwrap_err();
    assert!(err.contains("unknown token glow") && err.contains("bg:"), "bad colors: {err}");

    m.call("save_theme", args(json!({"name": "Magrathea", "base": "Paper", "colors": {"bg": "#002B36"}}))).unwrap();
    assert!(path.exists());

    let set = Hub::new(BTreeMap::new(), &path_str).settings();
    let got = theme_set(&set).tokens(&set.theme);
    let paper = theme_set(&default_set).tokens("Paper");
    assert_eq!(set.theme, "Magrathea");
    assert_eq!(got["bg"], "#002b36");
    assert_eq!(got["ink"], paper["ink"]);
}

#[test]
fn test_a_theme_file_carries_a_theme_to_another_switchboard() {
    let td1 = settled_dir();
    let src_h = Hub::new(BTreeMap::new(), &td1.path().join("state.json").to_string_lossy());
    let src = HubMcp::for_hub(&src_h);
    src.call("save_theme", args(json!({"name": "Magrathea", "base": "Amber", "colors": {"bg": "#002b36", "hover": "#ffffff20"}}))).unwrap();
    let file = src.call("export_theme", args(json!({"name": "Magrathea"}))).unwrap();

    let td2 = settled_dir();
    let path = td2.path().join("state.json").to_string_lossy().to_string();
    let dst_h = Hub::new(BTreeMap::new(), &path);
    let dst = HubMcp::for_hub(&dst_h);
    dst.call("import_theme", args(json!({"theme": file}))).unwrap();

    let src_set = src_h.settings();
    let want = theme_set(&src_set).tokens("Magrathea");
    let set = Hub::new(BTreeMap::new(), &path).settings();
    let got = theme_set(&set).tokens("Magrathea");
    assert_eq!(set.theme, "Magrathea");
    assert_eq!(got.len(), token_roles().len());
    for &k in token_roles().keys() {
        assert_eq!(got[k], want[k], "{k}");
    }

    dst.call(
        "import_theme",
        args(json!({"theme": r##"{"name": "Magrathea", "base": "Paper", "font": "Iosevka", "colors": {"bg": "#FFFFFF"}}"##})),
    )
    .unwrap();
    let dst_set = dst_h.settings();
    let got = theme_set(&dst_set).tokens("Magrathea");
    let paper = theme_set(&Settings::defaults()).tokens("Paper");
    assert_eq!(got["bg"], "#ffffff");
    assert_eq!(got["ink"], paper["ink"]);
}

#[test]
fn test_a_bad_theme_file_is_refused() {
    let set = Settings { theme: "Graphite".into(), ..Default::default() };
    for (file, want) in [
        (r##"{"name": "Marvin", "colours": {"bg": "#123456"}}"##, r#"not a theme file: it has no "colors""#),
        (r#"{"name": "Marvin"}"#, r#"not a theme file: it has no "colors""#),
        (r#"{"name": "Marvin", "colors": {}"#, "not a theme file"),
    ] {
        let err = parse_theme_file(theme_set(&set), file.as_bytes()).unwrap_err();
        assert!(err.contains(want), "{file}: got {err:?}, want {want:?}");
    }
}

#[test]
fn test_theme_files_carry_background_and_effects_and_old_files_stay_plain() {
    let mut set = Settings { theme: "Graphite".into(), ..Default::default() };
    let old = parse_theme_file(theme_set(&set), br##"{"name": "Old", "colors": {"bg": "#000000"}}"##).unwrap();
    assert!(old.look.background.is_none() && old.look.effects.is_none() && old.tokens["bg"] == "#000000");

    let file = r##"{"name": "Neon", "colors": {"bg": "#000000"},
        "background": {"type": "gradient", "from": "bg", "to": "panel", "angle": 135},
        "effects": {"need": "pulse", "scanlines": 0.4, "vignette": 1}}"##;
    let neon = parse_theme_file(theme_set(&set), file.as_bytes()).unwrap();
    let want = ThemeLook {
        background: Some(ThemeBackground { kind: "gradient".into(), from: "bg".into(), to: "panel".into(), angle: 135.0, ..Default::default() }),
        effects: Some(ThemeEffects { need: "pulse".into(), scanlines: 0.4, vignette: 1.0 }),
    };
    assert_eq!(neon.look, want);

    set.themes.insert("Neon".into(), neon.tokens);
    set.theme_looks.insert("Neon".into(), neon.look);
    let out = export_theme(theme_set(&set), "Neon").unwrap();
    set.themes.clear();
    set.theme_looks.clear();
    let again = parse_theme_file(theme_set(&set), out.as_bytes()).unwrap();
    assert_eq!(again.look, want);

    for (file, want) in [
        (r##"{"name": "X", "colors": {}, "background": {"type": "dots", "color": "#ff0000"}}"##, "is not a color token"),
        (r#"{"name": "X", "colors": {}, "background": {"type": "plasma"}}"#, "is not one of"),
        (r#"{"name": "X", "colors": {}, "background": {"type": "grid", "spacing": 2}}"#, "from 8 to 96"),
        (r#"{"name": "X", "colors": {}, "effects": {"need": "wobble"}}"#, "is not one of none, glow, pulse"),
        (r#"{"name": "X", "colors": {}, "effects": {"scanlines": 2}}"#, "from 0 to 1"),
        (r#"{"name": "X", "colors": {}, "effects": {"frag": "void main(){}"}}"#, "unknown field frag"),
    ] {
        let err = parse_theme_file(theme_set(&set), file.as_bytes()).unwrap_err();
        assert!(err.contains(want), "{file}: got {err:?}, want {want:?}");
    }
}
