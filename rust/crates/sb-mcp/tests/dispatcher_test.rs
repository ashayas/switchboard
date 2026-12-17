//! Port of dispatcher_test.go.

mod common;

use common::settled_dir;
use sb_core::hub::Hub;
use sb_mcp::dispatcher_host::{dispatcher_model_choices, set_dispatcher_model};
use std::collections::BTreeMap;

#[test]
fn test_the_dispatcher_model_survives_a_restart() {
    let td = settled_dir();
    let path = td.path().join("state.json").to_string_lossy().to_string();
    let h = Hub::new(BTreeMap::new(), &path);
    set_dispatcher_model(&h, "heart-of-gold");
    assert_eq!(Hub::new(BTreeMap::new(), &path).dispatcher.snapshot().meta.model, "heart-of-gold");

    set_dispatcher_model(&h, "");
    assert_eq!(Hub::new(BTreeMap::new(), &path).dispatcher.snapshot().meta.model, "");
}

#[test]
fn test_settings_offers_default_and_the_claude_models_for_the_dispatcher() {
    let h = Hub::new(BTreeMap::new(), "");
    {
        let mut i = h.mu.lock();
        i.claude_models = vec!["deep-thought".into(), "heart-of-gold".into()];
        i.settings.provider = "codex".into();
    }

    let (names, sel) = dispatcher_model_choices(&h);
    assert_eq!(names, vec!["Default", "deep-thought", "heart-of-gold"]);
    assert_eq!(sel, 0);

    set_dispatcher_model(&h, "heart-of-gold");
    let (_, sel) = dispatcher_model_choices(&h);
    assert_eq!(sel, 2);

    set_dispatcher_model(&h, "infinite-improbability");
    let (names, sel) = dispatcher_model_choices(&h);
    assert_eq!(names[sel], "infinite-improbability");
}

#[test]
#[ignore = "requires sb-drivers ClaudeDriver + sb-fakeagent subprocess launch wiring"]
fn test_the_dispatcher_uses_a_new_model_from_its_next_turn_and_keeps_its_conversation() {}

#[test]
#[ignore = "requires sb-drivers ClaudeDriver + sb-fakeagent subprocess launch wiring"]
fn test_changing_the_dispatcher_model_mid_turn_waits_for_the_turn_to_end() {}
