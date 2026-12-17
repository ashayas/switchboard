use caution_wire::*;
#[test]
fn go_json_golden() {
    let lines: Vec<_> = include_str!("fixtures/requests.jsonl").lines().collect();
    assert_eq!(to_go_json(&ClientRequest::default()).unwrap(), lines[0]);
    let req = ClientRequest {
        id: 42,
        kind: Request::OpenDialog,
        title: "<Open> & choose\u{2028}\u{2029}".into(),
        text: "a\nb".into(),
        name: "x".into(),
        types: vec!["png".into(), "é".into()],
        folders: true,
        multiple: true,
    };
    assert_eq!(to_go_json(&req).unwrap(), lines[1]);
    assert_eq!(
        to_go_json(&ClientRequest {
            id: -9,
            kind: Request::Unknown("future".into()),
            ..Default::default()
        })
        .unwrap(),
        lines[2]
    );
    assert_eq!(to_go_json(&TYPES).unwrap(), lines[3]);
    for line in &lines[..3] {
        let req: ClientRequest = serde_json::from_str(line).unwrap();
        assert_eq!(to_go_json(&req).unwrap(), *line);
    }
}
#[test]
fn go_combo_cases() {
    for (input, key, menu) in [
        ("i", "i", "cmd+i"),
        ("Shift+Cmd+A", "cmd+shift+a", "cmd+shift+a"),
        ("option+control+super+K", "cmd+ctrl+alt+k", "cmd+ctrl+alt+k"),
        ("ctrl+x", "ctrl+x", "ctrl+x"),
        ("shift+/", "shift+/", "shift+/"),
        ("cmd + Esc", "cmd+escape", "cmd+escape"),
        (" ", "space", "cmd+space"),
        ("ctrl+ ", "ctrl+space", "ctrl+space"),
        ("return", "enter", "cmd+enter"),
        ("+", "+", "cmd++"),
        ("cmd++", "cmd++", "cmd++"),
        ("cmd+=", "cmd+=", "cmd+="),
    ] {
        assert_eq!(combo(input).unwrap(), key);
        assert_eq!(menu_combo(input).unwrap(), menu);
    }
    for bad in ["", "cmd", "cmd+", "+k", "k+j", "cmmd+k"] {
        assert!(combo(bad).is_err());
        assert!(menu_combo(bad).is_err());
    }
}
#[test]
fn uri_cases() {
    assert_eq!(
        data_uri("data:text/plain,a+b%20%C3%A9").unwrap(),
        "a+b é".as_bytes()
    );
    assert_eq!(data_uri("data:;base64,YWJj").unwrap(), b"abc");
    for bad in ["data:", "data:,%xx", "data:;base64,!"] {
        assert!(data_uri(bad).is_err());
    }
}
#[test]
fn go_json_floats() {
    for (f, want) in [
        (0.0_f64, "0"),
        (-0.0_f64, "-0"),
        (3.0_f64, "3"),
        (-3.0_f64, "-3"),
        (0.5_f64, "0.5"),
        (0.1_f64 + 0.2_f64, "0.30000000000000004"),
        (1e-6_f64, "0.000001"),
        (1.5e-7_f64, "1.5e-7"),
        (1e-7_f64, "1e-7"),
        (1e-9_f64, "1e-9"),
        (2.5e-10_f64, "2.5e-10"),
        (1e-100_f64, "1e-100"),
        (123456789.0_f64, "123456789"),
        (1e20_f64, "100000000000000000000"),
        (9.999999999999999e20_f64, "999999999999999900000"),
        (1e21_f64, "1e+21"),
        (1.5e21_f64, "1.5e+21"),
        (-1e21_f64, "-1e+21"),
        (-1.5e-7_f64, "-1.5e-7"),
        (1e100_f64, "1e+100"),
    ] {
        assert_eq!(go_float(f), want, "go_float({f})");
        assert_eq!(to_go_json(&f).unwrap(), want, "to_go_json({f})");
    }
    for (f, want) in [
        (0.0_f32, "0"),
        (-0.0_f32, "-0"),
        (3.0_f32, "3"),
        (0.1_f32, "0.1"),
        (1e-6_f32, "0.000001"),
        (1.5e-7_f32, "1.5e-7"),
        (1e20_f32, "100000000000000000000"),
        (1e21_f32, "1e+21"),
        (-1e21_f32, "-1e+21"),
    ] {
        assert_eq!(go_float32(f), want, "go_float32({f})");
        assert_eq!(to_go_json(&f).unwrap(), want, "to_go_json({f}f32)");
    }
    // Non-finite floats serialize as null (matching serde_json & caution gojson).
    assert_eq!(go_float(f64::NAN), "null");
    assert_eq!(go_float(f64::INFINITY), "null");
    assert_eq!(to_go_json(&f64::NAN).unwrap(), "null");
    assert_eq!(to_go_json(&f64::NEG_INFINITY).unwrap(), "null");
    // Struct / Value serialization combines Go floats and HTML-safe string escaping.
    let v = serde_json::json!({
        "a": 3.0,
        "b": 1e21,
        "c": 1.5e-7,
        "d": -0.0,
        "s": "<a&b>\u{2028}\u{2029}",
    });
    assert_eq!(
        to_go_json(&v).unwrap(),
        r#"{"a":3,"b":1e+21,"c":1.5e-7,"d":-0,"s":"\u003ca\u0026b\u003e\u2028\u2029"}"#
    );
}
