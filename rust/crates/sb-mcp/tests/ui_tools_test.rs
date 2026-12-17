//! Port of ui_tools_test.go (all 7 tests).

mod common;

use common::{args, ui_named, ui_tools_fixture, DEMO_INTERFACE, UI_HEART_OF_GOLD};
use sb_core::hub::Hub;
use sb_mcp::ui_tools::{ui_call, UI_MAX_NODES};
use sb_uiscript::{ACTIONS, COMPONENTS, MAX_BYTES, MAX_INTERFACES};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn ui_spec(src: &str) -> Value {
    serde_json::from_str(src).unwrap()
}

#[test]
fn test_save_ui_stores_and_switches_to_a_valid_interface() {
    let (w, _m) = ui_tools_fixture();
    let msg = ui_call(&w.h, "save_ui", &args(json!({"interface": ui_spec(UI_HEART_OF_GOLD)}))).unwrap();
    assert!(msg.contains("Heart of Gold"), "reply {msg:?}");

    let (name, raw) = w.h.active_ui();
    assert_eq!(name, "Heart of Gold");
    let raw_bytes = sb_mcp::gojson::marshal_value(&raw.unwrap()).into_bytes();
    let ui = sb_uiscript::parse(&raw_bytes).unwrap();
    assert_eq!(ui.slots.unwrap().len(), 2);

    let set = Hub::new(BTreeMap::new(), &w.h.path).settings();
    assert!(set.interface == "Heart of Gold" && set.interfaces.contains_key("Heart of Gold"));

    ui_call(&w.h, "save_ui", &args(json!({"interface": ui_named("Heart of Gold")}))).unwrap();
    let (_, raw) = w.h.active_ui();
    let raw_bytes = sb_mcp::gojson::marshal_value(&raw.unwrap()).into_bytes();
    let ui = sb_uiscript::parse(&raw_bytes).unwrap();
    let slots = ui.slots.unwrap();
    assert!(slots.contains_key("header") && !slots.contains_key("board"));
    assert_eq!(w.h.settings().interfaces.len(), 1);
}

#[test]
fn test_save_ui_refuses_an_invalid_interface() {
    let (w, _m) = ui_tools_fixture();
    let bad = r#"{"name": "Vogon Poetry", "slots": {
      "board": {"type": "vstack", "kids": [{"type": "towel"}, {"type": "button", "text": "Go", "onClick": {"action": "demolish_earth"}}]},
      "railRow": {"type": "label", "text": "{{s.babelFish}}"}
    }}"#;
    let err = ui_call(&w.h, "save_ui", &args(json!({"interface": ui_spec(bad)}))).unwrap_err();
    for want in ["towel", "demolish_earth", "babelFish"] {
        assert!(err.contains(want), "error does not name {want}: {err}");
    }

    let big = json!({"name": "Hyperspace Bypass", "slots": {"header": {"type": "label", "text": "4".repeat(MAX_BYTES)}}}).to_string();
    let err = ui_call(&w.h, "save_ui", &args(json!({"interface": big}))).unwrap_err();
    assert!(err.contains("limit"), "oversized interface: {err}");

    assert!(ui_call(&w.h, "save_ui", &args(json!({"interface": ui_named("Default")}))).is_err());
    assert!(ui_call(&w.h, "save_ui", &args(json!({"interface": "{not json"}))).is_err());
    assert!(ui_call(&w.h, "save_ui", &args(json!({}))).is_err());

    for i in 0..MAX_INTERFACES {
        ui_call(&w.h, "save_ui", &args(json!({"interface": ui_named(&format!("Planet {i}"))}))).unwrap();
    }
    let err = ui_call(&w.h, "save_ui", &args(json!({"interface": ui_named("Magrathea")}))).unwrap_err();
    assert!(err.contains("limit"), "21st interface: {err}");

    ui_call(&w.h, "save_ui", &args(json!({"interface": ui_named("Planet 3")}))).unwrap();
    let set = w.h.settings();
    assert!(!set.interfaces.contains_key("Vogon Poetry") && set.interfaces.len() == MAX_INTERFACES && set.interface == "Planet 3");
}

#[test]
fn test_save_ui_refuses_an_interface_that_fails_the_dry_render() {
    let (w, _m) = ui_tools_fixture();
    ui_call(&w.h, "save_ui", &args(json!({"interface": ui_named("Earth")}))).unwrap();

    let missing = r#"{"name": "Deep Thought", "slots": {"board": {"type": "sb.stateDot", "props": {"session": "Deep Thought"}}}}"#;
    assert!(sb_uiscript::parse(missing).is_ok(), "fixture should pass static checks");
    let err = ui_call(&w.h, "save_ui", &args(json!({"interface": missing}))).unwrap_err();
    assert!(err.contains("slots.board") && err.contains("Deep Thought"), "dry render error: {err}");

    let too_many = r#"{"name": "Infinite Improbability", "slots": {"tile": {"type": "vstack", "each": "sessions", "as": "a", "kids": [
      {"type": "vstack", "each": "sessions", "as": "b", "kids": [
        {"type": "vstack", "each": "sessions", "as": "c", "kids": [
          {"type": "vstack", "each": "sessions", "as": "d", "kids": [
            {"type": "label", "each": "sessions", "as": "e", "text": "{{e.title}}"}]}]}]}]}}}"#;
    let err = ui_call(&w.h, "save_ui", &args(json!({"interface": too_many}))).unwrap_err();
    assert!(err.contains("slots.tile") && err.contains(&UI_MAX_NODES.to_string()), "node cap error: {err}");

    let set = w.h.settings();
    assert!(set.interface == "Earth" && set.interfaces.len() == 1);
}

#[test]
fn test_use_ui_switches_between_saved_interfaces_and_default() {
    let (w, _m) = ui_tools_fixture();
    for n in ["Earth", "Magrathea"] {
        ui_call(&w.h, "save_ui", &args(json!({"interface": ui_named(n)}))).unwrap();
    }
    ui_call(&w.h, "use_ui", &args(json!({"name": "Earth"}))).unwrap();
    assert_eq!(w.h.active_ui().0, "Earth");

    ui_call(&w.h, "use_ui", &args(json!({"name": "Default"}))).unwrap();
    assert!(w.h.active_ui().0.is_empty() && w.h.settings().interface.is_empty());

    assert!(ui_call(&w.h, "use_ui", &args(json!({"name": "Milliways"}))).is_err());
    assert!(ui_call(&w.h, "use_ui", &args(json!({}))).is_err());

    ui_call(&w.h, "use_ui", &args(json!({"name": "Magrathea"}))).unwrap();
    w.h.boot_ui(true);
    assert_eq!(w.h.active_ui().0, "", "shift start still shows interface");
    ui_call(&w.h, "use_ui", &args(json!({"name": "Magrathea"}))).unwrap();
    assert_eq!(w.h.active_ui().0, "Magrathea", "use_ui during a shift start should activate it");
}

#[test]
fn test_delete_ui_removes_an_interface_and_falls_back_to_default() {
    let (w, _m) = ui_tools_fixture();
    for n in ["Earth", "Magrathea"] {
        ui_call(&w.h, "save_ui", &args(json!({"interface": ui_named(n)}))).unwrap();
    }
    let msg = ui_call(&w.h, "delete_ui", &args(json!({"name": "Earth"}))).unwrap();
    let set = w.h.settings();
    assert!(!set.interfaces.contains_key("Earth") && set.interface == "Magrathea" && !msg.contains("Default"));

    let msg = ui_call(&w.h, "delete_ui", &args(json!({"name": "Magrathea"}))).unwrap();
    let set = w.h.settings();
    assert!(set.interfaces.is_empty() && set.interface.is_empty() && msg.contains("Default"));
    assert_eq!(w.h.active_ui().0, "");

    assert!(ui_call(&w.h, "delete_ui", &args(json!({"name": "Magrathea"}))).is_err());
    assert!(ui_call(&w.h, "delete_ui", &args(json!({"name": "Default"}))).is_err());
}

#[test]
fn test_get_ui_describes_the_format_and_returns_saved_json() {
    let (w, _m) = ui_tools_fixture();
    let out = ui_call(&w.h, "get_ui", &args(json!({}))).unwrap();
    let empty: Value = serde_json::from_str(&out).unwrap();
    assert!(empty["on"] == "Default" && empty["saved"].is_null());

    ui_call(&w.h, "save_ui", &args(json!({"interface": ui_spec(UI_HEART_OF_GOLD)}))).unwrap();
    ui_call(&w.h, "save_ui", &args(json!({"interface": ui_named("Earth")}))).unwrap();
    let out = ui_call(&w.h, "get_ui", &args(json!({}))).unwrap();
    let g: Value = serde_json::from_str(&out).unwrap();

    assert_eq!(g["on"], "Earth");
    let saved = g["saved"].as_array().unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[0]["name"], "Earth");
    assert_eq!(saved[0]["on"], true);
    assert_eq!(saved[1]["name"], "Heart of Gold");
    assert_eq!(saved[1]["on"], false);
    assert_eq!(saved[1]["slots"], json!(["board", "railRow"]));

    assert_eq!(g["slots"].as_array().unwrap().len(), 5);
    assert!(g["format"]["types"].as_array().unwrap().iter().any(|t| t == "glass"));
    assert!(!g["format"]["props"]["color"].as_str().unwrap_or("").is_empty());

    let sessions = g["data"]["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["cost"], "dollars");
    assert_eq!(sessions[0]["title"], "text");
    assert_eq!(g["data"]["groups"].as_object().unwrap().len(), 8);

    let actions = g["actions"].as_array().unwrap();
    assert_eq!(actions.len(), ACTIONS.len());
    let find_action = |n: &str| actions.iter().find(|a| a["action"] == n).unwrap()["takes"].as_str().unwrap();
    assert_eq!(find_action("open_session"), "session");
    assert_eq!(find_action("filter_goal"), "goal");
    assert_eq!(find_action("new_session"), "");

    let comps = g["components"].as_array().unwrap();
    assert_eq!(comps.len(), COMPONENTS.len());
    let comp_props = |t: &str| comps.iter().find(|c| c["type"] == t).unwrap()["props"].as_array().unwrap().clone();
    assert!(comp_props("sb.tile").iter().any(|p| p == "session"));
    assert!(!comp_props("sb.inbox").iter().any(|p| p == "session"));

    let one = ui_call(&w.h, "get_ui", &args(json!({"name": "Heart of Gold"}))).unwrap();
    let ui = sb_uiscript::parse(&one).unwrap();
    assert_eq!(ui.name, "Heart of Gold");
    assert_eq!(ui.slots.unwrap()["railRow"].as_ref().unwrap().on_click.as_ref().unwrap().action, "open_session");

    assert!(ui_call(&w.h, "get_ui", &args(json!({"name": "Milliways"}))).is_err());
    assert!(ui_call(&w.h, "get_ui", &args(json!({"name": "Default"}))).is_err());
}

#[test]
fn test_demo_interface_saves() {
    let (w, _m) = ui_tools_fixture();
    ui_call(&w.h, "save_ui", &args(json!({"interface": DEMO_INTERFACE}))).unwrap();
}
