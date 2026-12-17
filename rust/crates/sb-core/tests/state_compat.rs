//! state.json compatibility: fixtures written by Go's encoding/json from copies of the
//! Go type definitions (generator: tests/fixtures/gen_go.txt, run with `go run . <dir>`).
//! Rust must load them and write them back byte for byte.

use sb_core::state;

fn round_trip(name: &str) {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    let go = std::fs::read(&path).unwrap();
    let s = state::parse(&go).unwrap_or_else(|e| panic!("{name}: {e}"));
    let rust = state::encode(&s);
    if rust != go {
        let (g, r) = (String::from_utf8_lossy(&go), String::from_utf8_lossy(&rust));
        // The only allowed difference: Go keeps nil vs empty for collections written
        // without omitempty (`null` vs `{}`/`[]`); Rust writes `null` for both.
        for (i, (a, b)) in g.lines().zip(r.lines()).enumerate() {
            if a == b {
                continue;
            }
            let nilish = |s: &str| s.ends_with("null") || s.ends_with("{}") || s.ends_with("[]")
                || s.ends_with("null,") || s.ends_with("{},") || s.ends_with("[],");
            let key = |s: &str| s.split(':').next().unwrap_or("").to_string();
            assert!(nilish(a) && nilish(b) && key(a) == key(b), "{name}: line {}:\n go:   {a}\n rust: {b}", i + 1);
        }
        assert_eq!(g.lines().count(), r.lines().count(), "{name}: line count");
    }
    // And the value survives a second trip.
    assert_eq!(state::parse(&rust).unwrap(), s);
}

#[test]
fn go_state_full_round_trips() {
    round_trip("full.json");
}

#[test]
fn go_state_empty_round_trips() {
    round_trip("empty.json");
}

#[test]
fn go_state_sparse_round_trips() {
    round_trip("sparse.json");
}

#[test]
fn hub_loads_and_resaves_go_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    let src = format!("{}/tests/fixtures/full.json", env!("CARGO_MANIFEST_DIR"));
    std::fs::copy(&src, &path).unwrap();
    let h = sb_core::Hub::new(Default::default(), path.to_str().unwrap());
    assert_eq!(h.agents().len(), 2);
    assert_eq!(h.archived().len(), 0, "the archived copy of the dispatcher is skipped");
    assert_eq!(h.settings().theme, "Phosphor");
    h.save();
    let back = state::parse(&std::fs::read(&path).unwrap()).unwrap();
    let orig = state::parse(&std::fs::read(&src).unwrap()).unwrap();
    assert_eq!(back.sessions.len(), orig.sessions.len());
    // Go's newAgent drops a saved cost for codex/gemini/cloud sessions (cost unknown).
    let mut want0 = orig.sessions[0].clone();
    want0.cost = None;
    assert_eq!(back.sessions[0], want0);
    assert_eq!(back.sessions[1], orig.sessions[1]);
    assert_eq!(back.limits, orig.limits);
    assert_eq!(back.done_goals, orig.done_goals);
    assert_eq!(back.done_at, orig.done_at);
    // The dispatcher moved to its configured host, so (as in Go) it got a new id and
    // its draft is saved under that id as well.
    assert_eq!(back.drafts.get("plain"), orig.drafts.get("plain"));
    assert_ne!(back.dispatcher.as_ref().unwrap().id, "plain");
    assert_eq!(back.dispatcher.as_ref().unwrap().host, "box");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
