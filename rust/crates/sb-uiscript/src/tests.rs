use super::*;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

fn fixtures() -> Value {
    serde_json::from_str(include_str!("go_fixtures.json")).unwrap()
}
fn ui_with(slot: &str, node: &str) -> String {
    format!(r#"{{"name":"T","slots":{{{slot:?}:{node}}}}}"#)
}
fn test_data() -> Map<String, Value> {
    let a = json!({"id":"a1","title":"Alpha","state":"Working","cost":1.5,"elapsed":125,"selected":true,"key":1,"goalDone":false});
    let b = json!({"id":"b2","title":"Beta","state":"Ready","cost":0.25,"elapsed":3,"selected":false,"goalDone":true});
    json!({
        "sessions":[a.clone(),b.clone()],"groups":{"work":[a.clone()],"idle":[b.clone()],"need":[]},
        "goals":[{"name":"ship","done":false,"sessions":[a,b]}],
        "totals":{"need":0,"work":1,"done":0,"spent":1.75},
        "limits":[{"provider":"claude","name":"Claude","five":12.0,"week":85.5,"hasFive":true,"hasWeek":true,"fiveResets":"15:04","weekResets":"Sat 05:00"},
                  {"provider":"codex","name":"Codex","five":0.0,"week":3.0,"hasFive":false,"hasWeek":true,"fiveResets":"","weekResets":""}],
        "view":{"columns":4,"width":1280.5,"goal":"","project":"sb"}
    }).as_object().unwrap().clone()
}
fn session_scope(index: usize) -> Scope {
    let data = test_data();
    let s = data["sessions"][index].clone();
    new_scope(data, Some(s))
}
fn slot<'a>(ui: &'a Interface, name: &str) -> &'a Node {
    ui.slots.as_ref().unwrap()[name].as_ref().unwrap()
}
fn kid(n: &Node, index: usize) -> &Node {
    n.kids[index].as_ref().unwrap()
}
fn each(path: &str, name: &str, cond: &str) -> Node {
    Node {
        each: path.into(),
        r#as: name.into(),
        r#if: cond.into(),
        ..Node::default()
    }
}

#[test]
fn test_parse_ui_doc_example() {
    let ui = parse(fixtures()["doc_example"].as_str().unwrap()).unwrap();
    assert_eq!(ui.name, "Compact wall");
    let grid = kid(slot(&ui, "board"), 1);
    assert_eq!(grid.r#type, "grid");
    assert_eq!(grid.each, "groups.work");
    assert_eq!(grid.r#as, "s");
    assert_eq!(kid(grid, 0).props["session"], "{{s.id}}");
    let row = slot(&ui, "railRow");
    let click = row.on_click.as_ref().unwrap();
    assert_eq!(click.action, "open_session");
    assert_eq!(click.session, "{{s.id}}");
    assert_eq!(kid(row, 2).r#if, "s.cost > 1");
    assert_eq!(kid(row, 2).text, "${{s.cost}}");
}
#[test]
fn test_parse_ui_refusals() {
    for case in fixtures()["refusals"].as_array().unwrap() {
        let src = case[1].as_str().unwrap();
        let want = case[2].as_str().unwrap();
        let errors = parse(src).expect_err(case[0].as_str().unwrap());
        assert!(
            errors.join("\n").contains(want),
            "{}: want {want:?}, got {errors:?}",
            case[0]
        );
    }
}
#[test]
fn test_parse_ui_reports_location_and_all_errors() {
    let errors = parse(ui_with(
        "board",
        r#"{"type":"vstack","kids":[{"type":"label","props":{"gap":"x"}},{"type":"nope"}]}"#,
    ))
    .unwrap_err();
    assert_eq!(errors.len(), 2);
    assert!(errors[0].starts_with("slots.board.kids[0].props.gap: "));
    assert!(errors[1].starts_with("slots.board.kids[1].type: "));
}
#[test]
fn test_parse_ui_accepts() {
    for src in fixtures()["accepts"].as_array().unwrap() {
        parse(src.as_str().unwrap()).unwrap();
    }
}
#[test]
fn test_check_ui_name() {
    let saved: BTreeMap<_, _> = (0..MAX_INTERFACES)
        .map(|i| (format!("ui{i}"), "{}".to_string()))
        .collect();
    check_name("ui3", &saved).unwrap();
    assert!(check_name("new", &saved)
        .unwrap_err()
        .to_string()
        .contains("limit"));
    let empty = BTreeMap::<String, String>::new();
    assert!(check_name("Default", &empty).is_err());
    assert!(check_name(" ", &empty).is_err());
    check_name("Mine", &empty).unwrap();
}
#[test]
fn test_ui_bindings() {
    let sc = session_scope(1);
    for case in fixtures()["bindings"].as_array().unwrap() {
        let input = case[0].as_str().unwrap();
        assert_eq!(
            sc.interp(input).unwrap(),
            case[1].as_str().unwrap(),
            "{input}"
        );
    }
    assert!(sc.interp("{{s.id").is_err());
    assert!(
        new_scope(json!({"groups":{}}).as_object().unwrap().clone(), None)
            .interp("{{groups}}")
            .is_err()
    );
}
#[test]
fn test_ui_value_keeps_types() {
    let sc = session_scope(0);
    for (input, want) in [
        (json!("{{view.columns}}"), json!(4)),
        (json!("{{s.selected}}"), json!(true)),
        (json!("{{s.cost}}"), json!(1.5)),
        (json!("id {{s.id}}"), json!("id a1")),
        (json!(12.0), json!(12.0)),
    ] {
        assert_eq!(sc.value(&input).unwrap(), want);
    }
    assert_eq!(sc.value(&json!("{{update.ready}}")).unwrap(), Value::Null);
    assert_eq!(
        sc.action(&Action {
            action: "open_session".into(),
            session: "{{s.id}}".into(),
            ..Action::default()
        })
        .unwrap(),
        Action {
            action: "open_session".into(),
            session: "a1".into(),
            ..Action::default()
        }
    );
}
#[test]
fn test_ui_conditions() {
    let sc = session_scope(0);
    for case in fixtures()["conditions"].as_array().unwrap() {
        let input = case[0].as_str().unwrap();
        assert_eq!(
            sc.cond(input).unwrap(),
            case[1].as_bool().unwrap(),
            "{input}"
        );
    }
    assert!(sc.cond("s.title > 1").is_err());
    assert!(sc.cond("s.cost >").is_err());
}
#[test]
fn test_ui_expand_each_and_if() {
    let root = new_scope(test_data(), None);
    for (node, want) in [
        (each("sessions", "x", ""), "Alpha,Beta"),
        (each("groups.work", "x", ""), "Alpha"),
        (each("groups.need", "x", ""), ""),
        (each("groups.fail", "x", ""), ""),
        (each("sessions", "x", "x.cost < 1"), "Beta"),
        (each("sessions", "x", "x.state == 'Done'"), ""),
        (each("view", "x", ""), "error: view is not a list"),
    ] {
        let got = match root.expand(&node) {
            Err(e) => format!("error: {e}"),
            Ok(scs) => scs
                .iter()
                .map(|s| s.interp("{{x.title}}").unwrap())
                .collect::<Vec<_>>()
                .join(","),
        };
        assert_eq!(got, want, "{node:?}");
    }
    let scs = root
        .expand(&Node {
            r#if: "totals.work > 0".into(),
            ..Node::default()
        })
        .unwrap();
    assert_eq!(scs.len(), 1);
    assert_eq!(scs[0], root);
    assert!(root
        .expand(&Node {
            r#if: "totals.work > 5".into(),
            ..Node::default()
        })
        .unwrap()
        .is_empty());
    let lims = root
        .expand(&each("limits", "l", "l.hasWeek && l.week > 50"))
        .unwrap();
    assert_eq!(lims.len(), 1);
    assert_eq!(
        lims[0]
            .interp("{{l.name}} {{l.five}}/{{l.week}} {{l.weekResets}}")
            .unwrap(),
        "Claude 12/85.5 Sat 05:00"
    );
    let goals = root.expand(&each("goals", "g", "")).unwrap();
    assert_eq!(goals.len(), 1);
    let inner = goals[0]
        .expand(&each("g.sessions", "t", "t.goalDone || g.done"))
        .unwrap();
    assert_eq!(inner.len(), 1);
    assert_eq!(
        inner[0]
            .interp("{{g.name}}:{{t.title}}:{{t.cost}}")
            .unwrap(),
        "ship:Beta:0.25"
    );
}
#[test]
fn test_parse_table() {
    let ui=parse(ui_with("board",r#"{"type":"table","each":"sessions","as":"s","props":{"columns":[{"title":"State","width":24,"align":"center"},{"title":"Title","weight":3}]},"onClick":{"action":"open_session","session":"{{s.id}}"},"kids":[{"type":"sb.stateDot","props":{"session":"{{s.id}}"}},{"type":"label","text":"{{s.title}}"}]}"#)).unwrap();
    let n = slot(&ui, "board");
    let cols = columns(&n.props["columns"]).unwrap();
    assert_eq!(
        cols,
        vec![
            Column {
                title: "State".into(),
                width: 24.0,
                align: "center".into(),
                ..Column::default()
            },
            Column {
                title: "Title".into(),
                weight: 3.0,
                ..Column::default()
            }
        ]
    );
    assert_eq!(n.each, "sessions");
    assert_eq!(n.r#as, "s");
    assert_eq!(n.kids.len(), 2);
    assert_eq!(n.on_click.as_ref().unwrap().session, "{{s.id}}");
}

#[test]
fn test_parse_node_and_wire_roundtrip() {
    let n = parse_node(
        "tile",
        br#"{"type":"label","text":"{{s.title}}","props":{"color":"$ink"}}"#,
    )
    .unwrap();
    assert_eq!(n.r#type, "label");
    assert_eq!(n.text, "{{s.title}}");
    let encoded = serde_json::to_string(&n).unwrap();
    let reparsed = parse_node("tile", encoded.as_bytes()).unwrap();
    assert_eq!(reparsed, n);
    let errs = parse_node("board", br#"{"type":"label","text":"{{s.title}}"}"#).unwrap_err();
    assert!(errs.join("\n").contains("unknown path s.title"));
}
