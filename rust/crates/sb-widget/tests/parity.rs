use sb_widget::*;use serde_json::json;
#[test]
fn show_widget_refuses_input_outside_the_schema_and_limits() {
    let cases: Vec<(String, serde_json::Value)> =
        serde_json::from_str(include_str!("rejected.json")).unwrap();
    assert_eq!(cases.len(), 17);
    for (n, v) in cases {
        assert!(parse(&v).is_err(), "{n} accepted")
    }
    assert!(parse(&json!({
        "kind": "keyvalue",
        "keyvalue": {"items": [{"key": "a", "value": "x".repeat(64 << 10)}]}
    }))
    .unwrap_err()
    .to_string()
    .contains("64 KB"));
    let w = parse(&json!({
        "kind": "table",
        "table": {
            "columns": [{"title": "a"}, {"title": "b"}],
            "rows": [{"cells": ["y".repeat(300)]}]
        }
    }))
    .unwrap();
    let c = &w.table.unwrap().rows[0].cells;
    assert_eq!(c.len(), 2);
    assert_eq!(c[0].chars().count(), 200);
    assert!(c[0].ends_with('…'));
    assert_eq!(c[1], "");
}

#[test]
fn widget_events_replies_and_tool_results() {
    let w = Widget {
        id: "deploy-1".into(),
        kind: "buttons".into(),
        ..Default::default()
    };
    let ev = event(
        &w,
        &Answer {
            clicked: "Ship".into(),
            ..Default::default()
        },
    );
    assert_eq!(
        ev,
        r#"<switchboard-widget id="deploy-1" kind="buttons">{"clicked":"Ship"}</switchboard-widget>"#
    );
    assert_eq!(event_label(&ev), "Clicked “Ship”");
    let (rs, rest) = replies(&format!("before {ev} after"));
    assert_eq!(rs.len(), 1);
    assert_eq!(rs[0].id, "deploy-1");
    assert_eq!(rs[0].answer.clicked, "Ship");
    assert_eq!(rest, "before  after");

    let form_ev = event(
        &Widget {
            id: "f1".into(),
            kind: "form".into(),
            ..Default::default()
        },
        &Answer {
            values: [("env".into(), "prod".into())].into_iter().collect(),
            ..Default::default()
        },
    );
    assert_eq!(event_label(&form_ev), "Submitted a form");
    assert_eq!(event_label("plain message"), "plain message");

    assert_eq!(tool_result("shown deploy-1"), Some("deploy-1".into()));
    assert_eq!(tool_result("  updated foo_bar "), Some("foo_bar".into()));
    assert_eq!(tool_result("shown Bad!"), None);
    assert_eq!(tool_result("other deploy-1"), None);
}

#[test]
fn widget_image_load_and_read_validation() {
    let mut img = Image {
        path: std::env::temp_dir().to_string_lossy().into_owned(),
        ..Default::default()
    };
    assert!(img.read().unwrap_err().to_string().contains("is a folder"));
    assert!(img
        .load(b"not an image".to_vec())
        .unwrap_err()
        .to_string()
        .contains("not a PNG, JPEG, GIF or WebP"));

    // Minimal valid 1x1 PNG
    let png = vec![
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, b'I', b'D', b'A', b'T', 0x08, 0xD7, 0x63, 0xF8,
        0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00,
        0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
    ];
    img.load(png).unwrap();
    assert_eq!((img.typ.as_str(), img.w, img.h), ("image/png", 1, 1));
}
#[test]fn shader_widget_refuses_preprocessor_lines(){let body="vec4 effect(vec2 uv) { return vec4(uv, 0.0, 1.0); }";for f in [format!("#define A 1.0\n{body}"),format!("{body}\n  \t#define A 1.0"),format!("{body}\r#pragma optimize(off)"),format!("#define A 1.0+1.0\n#define B A+A\n{body}")]{assert!(parse(&json!({"kind":"shader","shader":{"frag":f}})).is_err())}assert!(parse(&json!({"kind":"shader","shader":{"frag":format!("// tint #ff8800\n{body}")}})).is_ok());}
