//! Port of operator_tools_test.go (excluding TestHandoffBrief,
//! TestHandoffBriefAfterLimit, TestHandoffFolder which are claimed by drivers
//! in SB-PLAN.md).

mod common;

use common::{args, named_stub};
use sb_core::operator::operator_mode;
use sb_core::types::Operator;
use sb_mcp::hub::HubMcp;
use sb_mcp::operator_tools::{agency_of, operator_named, set_operator_fields};
use serde_json::json;

#[test]
fn test_agency_mode() {
    let (_td, h, a, _d) = named_stub("Arthur");
    let cwd = a.meta().cwd;
    let above = |mode: &str, granted: &str| {
        h.start_reasons("", &cwd, mode, granted).iter().any(|w| w.contains(" is above "))
    };
    for (mode, granted, want) in [
        ("acceptEdits", "", true),
        ("acceptEdits", "acceptEdits", false),
        ("auto", "acceptEdits", true),
        ("plan", "plan", false),
        ("bypassPermissions", "bypassPermissions", true),
    ] {
        assert_eq!(above(mode, granted), want, "{mode} with {granted:?}");
    }
}

#[test]
fn test_operator_names() {
    let (_td, h, _a, _d) = named_stub("Arthur");
    let m = HubMcp::for_hub(&h);
    m.call("create_operator", args(json!({"name": "Zaphod", "specialty": "tests"}))).unwrap();

    let set = h.settings();
    let o = operator_named(&set, "@zaphod").expect("created operator");
    assert!(o.auto_pick && agency_of(o) == "worker", "created {o:?}");

    for name in ["ZAPHOD", "Dispatcher", " "] {
        assert!(m.call("create_operator", args(json!({"name": name}))).is_err(), "create {name:?} was allowed");
    }

    m.call("update_operator", args(json!({"operator": "zaphod", "auto_pick": false, "agency": "advisor"}))).unwrap();
    let set = h.settings();
    let o = operator_named(&set, "Zaphod").expect("updated operator");
    assert!(!o.auto_pick && o.specialty == "tests" && operator_mode(&o.id, &o.agency) == "plan", "updated {o:?}");
}

#[test]
fn test_operator_icon() {
    let mut o = Operator::default();
    set_operator_fields(&mut o, &args(json!({"icon": " Rocket "}))).unwrap();
    assert_eq!(o.icon, "rocket");
    assert!(set_operator_fields(&mut o, &args(json!({"icon": "dragon"}))).is_err(), "dragon accepted");
}
