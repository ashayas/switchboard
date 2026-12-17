//! Port of sprite_tools_test.go (all 7 tests).

mod common;

use common::{args, settled_dir};
use sb_core::hub::Hub;
use sb_core::sprite::{
    builtin_sprite, custom_sprite, keep_custom_sprites, parse_sprite_file, set_sprite_on,
    sprite_frame, sprite_named, sprite_names, sprite_text, sprites, sprites_on, Canvas, SpriteDef,
    MAX_SPRITE_FRAMES, SPRITE_LETTERS, SPRITE_W,
};
use sb_core::types::Settings;
use sb_mcp::hub::HubMcp;
use sb_mcp::theme::theme_set;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

#[test]
fn test_the_dispatcher_saves_a_custom_sprite_that_survives_a_restart() {
    let td = settled_dir();
    let path = td.path().join("state.json").to_string_lossy().to_string();
    let h = Hub::new(BTreeMap::new(), &path);
    let m = HubMcp::for_hub(&h);

    assert!(m.call("save_sprite", args(json!({"name": "rocket", "frames": [["#"]]}))).is_err());

    let bad = json!({
        "name": "Marvin",
        "still": 3,
        "frames": [
            ["#".repeat(SPRITE_W + 1)],
            ["#", "#", "#", "#", "#", "#", "#", "#", "#", "#", "#"],
            ["#zq"],
        ]
    });
    let err = m.call("save_sprite", args(bad)).unwrap_err();
    for want in ["frame 0 row 0 is 49 wide", "frame 1 has 11 rows", r#"frame 2 row 0 uses "zq""#, "still frame 3"] {
        assert!(err.contains(want), "missing {want:?} in {err}");
    }
    let too_many: Vec<Value> = (0..=MAX_SPRITE_FRAMES).map(|_| json!(["#"])).collect();
    assert!(m.call("save_sprite", args(json!({"name": "Marvin", "frames": too_many}))).is_err());
    assert!(h.settings().sprites.is_empty());

    h.mu.lock().settings.sprites_off = vec!["Marvin".into()];
    let frames = json!([["  ##", " a  "], ["  ++", " w  "]]);
    m.call("save_sprite", args(json!({"name": "Marvin", "still": 1, "frames": frames}))).unwrap();

    let set = Hub::new(BTreeMap::new(), &path).settings();
    let (sp, ok) = sprite_named(&set.sprites, "Marvin");
    assert!(ok && sp.frames == 2 && sp.still == 1 && sprites_on(&set.sprites, &set.sprites_off).contains(&"Marvin".to_string()));
    assert_eq!(sprite_text(&sp, 1), vec!["  ++", " w"]);

    let g_set = Settings { theme: "Graphite".into(), sprites: set.sprites.clone(), ..Default::default() };
    let p_set = Settings { theme: "Paper".into(), sprites: set.sprites.clone(), ..Default::default() };
    let f1 = sprite_frame(&g_set.sprites, &theme_set(&g_set).tokens("Graphite"), "Marvin", 0);
    let f2 = sprite_frame(&p_set.sprites, &theme_set(&p_set).tokens("Paper"), "Marvin", 0);
    assert_ne!(f1, f2, "a custom sprite ignores the theme");
}

#[test]
fn test_get_sprite_lists_sprites_and_returns_frames_that_redraw() {
    let h = Hub::new(BTreeMap::new(), "");
    let m = HubMcp::for_hub(&h);
    {
        let mut i = h.mu.lock();
        i.settings.sprites.insert("Heart of Gold".into(), SpriteDef { frames: vec![vec!["aa".into()]], still: 0 });
        i.settings.sprites_off = vec!["teacup".into()];
    }

    let out = m.call("get_sprite", args(json!({}))).unwrap();
    let list: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(list["width"], SPRITE_W);
    assert_eq!(list["palette"].as_array().unwrap().len(), SPRITE_LETTERS.len());

    let mut got: HashMap<String, (bool, bool)> = HashMap::new();
    for s in list["sprites"].as_array().unwrap() {
        got.insert(
            s["name"].as_str().unwrap().to_string(),
            (s["builtin"].as_bool().unwrap(), s["on"].as_bool().unwrap()),
        );
    }
    assert_eq!(got["Heart of Gold"], (false, true));
    assert_eq!(got["teacup"], (true, false));
    assert_eq!(got["gears"], (true, true));

    let out = m.call("get_sprite", args(json!({"name": "signal"}))).unwrap();
    let signal: Value = serde_json::from_str(&out).unwrap();
    let b = builtin_sprite("signal").unwrap();
    let frames: Vec<Vec<String>> = serde_json::from_value(signal["frames"].clone()).unwrap();
    assert_eq!(frames.len() as i64, b.frames);
    assert_eq!(signal["still"].as_i64().unwrap(), b.still);

    let redrawn = custom_sprite("copy", &SpriteDef { frames, still: 0 });
    for i in 0..b.frames {
        let mut want = Canvas::default();
        let mut have = Canvas::default();
        b.paint(&mut want, i);
        redrawn.paint(&mut have, i);
        assert_eq!(want, have, "frame {i} does not redraw the same");
    }
    assert!(m.call("get_sprite", args(json!({"name": "Vogon"}))).is_err());
}

#[test]
fn test_saved_sprites_load_when_the_built_ins_change() {
    let td = settled_dir();
    let path = td.path().join("state.json");
    std::fs::write(
        &path,
        r#"{"settings": {"theme": "Paper",
        "spritesOff": ["towel", "42", "rocket", "Heart of Gold"],
        "sprites": {"Heart of Gold": {"frames": [["aa"]]}, "rocket": {"frames": [["nn"], ["ff"]]}, "my rocket": {"frames": [["rr"]]}}}}"#,
    )
    .unwrap();
    let mut set = Hub::new(BTreeMap::new(), &path.to_string_lossy()).settings();
    // Apply keep_custom_sprites (in Go called inside newHub; core-A has a TODO comment for it).
    keep_custom_sprites(&mut set.sprites, &mut set.sprites_off);

    let mut want: Vec<String> = sprites().iter().map(|s| s.name.clone()).collect();
    let mut want_names = want.clone();
    want_names.extend(["Heart of Gold", "my rocket", "my rocket 2"].map(String::from));
    assert_eq!(sprite_names(&set.sprites), want_names);

    want.push("my rocket".into());
    assert_eq!(sprites_on(&set.sprites, &set.sprites_off), want);

    let (sp, ok) = sprite_named(&set.sprites, "my rocket 2");
    assert!(ok && sp.frames == 2);
}

#[test]
fn test_delete_sprite_removes_only_custom_sprites() {
    let h = Hub::new(BTreeMap::new(), "");
    let m = HubMcp::for_hub(&h);
    {
        let mut i = h.mu.lock();
        i.settings.sprites.insert("Arthur".into(), SpriteDef { frames: vec![vec!["#".into()]], still: 0 });
        i.settings.sprites_off = vec!["Arthur".into()];
    }
    assert!(m.call("delete_sprite", args(json!({"name": "gears"}))).is_err());
    assert!(m.call("delete_sprite", args(json!({"name": "Ford"}))).is_err());
    m.call("delete_sprite", args(json!({"name": "Arthur"}))).unwrap();
    let set = h.settings();
    assert!(!sprite_named(&set.sprites, "Arthur").1 && set.sprites_off.is_empty());
}

#[test]
fn test_working_sessions_pick_only_sprites_that_are_on_and_one_always_stays_on() {
    let custom = BTreeMap::from([
        ("Trillian".to_string(), SpriteDef { frames: vec![vec!["r".into()]], still: 0 }),
        ("Zaphod".to_string(), SpriteDef { frames: vec![vec!["n".into()]], still: 0 }),
    ]);
    let mut off: Vec<String> = Vec::new();
    for s in sprites() {
        assert!(set_sprite_on(&custom, &mut off, &s.name, false), "could not turn {} off", s.name);
    }
    assert!(set_sprite_on(&custom, &mut off, "Trillian", false));
    assert!(!set_sprite_on(&custom, &mut off, "Zaphod", false));
    assert_eq!(sprites_on(&custom, &off), vec!["Zaphod"]);

    let _ = custom.get("Zaphod").unwrap();
    set_sprite_on(&custom, &mut off, "Trillian", true);
    set_sprite_on(&custom, &mut off, "Zaphod", false);
    assert_eq!(sprites_on(&custom, &off), vec!["Trillian"]);
}

#[test]
fn test_a_sprite_file_carries_an_animation_to_another_switchboard() {
    let td1 = settled_dir();
    let src_h = Hub::new(BTreeMap::new(), &td1.path().join("state.json").to_string_lossy());
    let src = HubMcp::for_hub(&src_h);
    src.call("save_sprite", args(json!({"name": "Marvin", "still": 1, "frames": [["  ##", " a  "], ["  ++", " w  "]]}))).unwrap();
    let file = src.call("export_sprite", args(json!({"name": "Marvin"}))).unwrap();

    let td2 = settled_dir();
    let path = td2.path().join("state.json").to_string_lossy().to_string();
    let dst_h = Hub::new(BTreeMap::new(), &path);
    let dst = HubMcp::for_hub(&dst_h);
    dst_h.mu.lock().settings.sprites_off = vec!["Marvin".into()];
    dst.call("import_sprite", args(json!({"sprite": file}))).unwrap();

    let set = Hub::new(BTreeMap::new(), &path).settings();
    let (want, _) = sprite_named(&src_h.settings().sprites, "Marvin");
    let (got, ok) = sprite_named(&set.sprites, "Marvin");
    assert!(ok && got.frames == want.frames && got.still == want.still && sprites_on(&set.sprites, &set.sprites_off).contains(&"Marvin".to_string()));
    for i in 0..want.frames {
        assert_eq!(sprite_text(&got, i), sprite_text(&want, i));
    }

    dst.call("import_sprite", args(json!({"sprite": r#"{"name": "Marvin", "speed": 2, "frames": [["rrr"]]}"#}))).unwrap();
    let (sp, _) = sprite_named(&dst_h.settings().sprites, "Marvin");
    assert!(sp.frames == 1 && sprite_text(&sp, 0)[0] == "rrr");
}

#[test]
fn test_a_bad_sprite_file_is_refused() {
    for (file, want) in [
        (r##"{"name": "Marvin", "frame": [["#"]]}"##, r#"not an animation file: it has no "frames""#),
        (r##"{"name": "Marvin", "still": "0", "frames": [["#"]]}"##, "still frame 0 is not one of the frames"),
        (r##"{"name": "Marvin", "frames": [["#"]]"##, "not an animation file"),
    ] {
        let err = parse_sprite_file(file.as_bytes()).unwrap_err();
        assert!(err.contains(want), "{file}: got {err:?}, want {want:?}");
    }
}
