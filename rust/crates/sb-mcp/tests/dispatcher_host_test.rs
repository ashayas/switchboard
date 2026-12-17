//! Port of dispatcher_host_test.go.

use sb_core::types::{Account, HostConfig, Settings};
use sb_mcp::dispatcher_host::{dispatcher_warning, fix_dispatcher_place, found_agents};

#[test]
fn test_disp_place() {
    let bx = HostConfig {
        name: "heart-of-gold".into(),
        kind: "docker".into(),
        accounts: vec![Account { name: "ford".into(), ..Default::default() }],
        ..Default::default()
    };
    let cases = [
        ("kept", Settings { hosts: vec![bx.clone()], dispatcher_host: "heart-of-gold".into(), dispatcher_account: "ford".into(), ..Default::default() }, "heart-of-gold", "ford"),
        ("host gone", Settings { dispatcher_host: "heart-of-gold".into(), dispatcher_account: "ford".into(), ..Default::default() }, "", ""),
        ("acct gone", Settings { hosts: vec![bx.clone()], dispatcher_host: "heart-of-gold".into(), dispatcher_account: "arthur".into(), ..Default::default() }, "heart-of-gold", ""),
        ("local acct", Settings { accounts: vec![Account { name: "arthur".into(), ..Default::default() }], hosts: vec![bx.clone()], dispatcher_account: "arthur".into(), ..Default::default() }, "", "arthur"),
        ("wrong side", Settings { hosts: vec![bx], dispatcher_account: "ford".into(), ..Default::default() }, "", ""),
    ];
    for (name, mut s, want_host, want_acct) in cases {
        fix_dispatcher_place(&mut s);
        assert_eq!((s.dispatcher_host.as_str(), s.dispatcher_account.as_str()), (want_host, want_acct), "{name}");
    }
}

#[test]
fn test_disp_warn() {
    assert_eq!(dispatcher_warning("heart-of-gold", true, true, &["claude".into()], "linux", ""), "");
    assert!(dispatcher_warning("", true, true, &[], "darwin", "").contains("Settings > Hosts"));
    assert!(dispatcher_warning("heart-of-gold", false, false, &[], "", "").contains("heart-of-gold, which is unreachable"));
    assert_eq!(dispatcher_warning("heart-of-gold", true, false, &[], "", ""), "");
    let w = dispatcher_warning("heart-of-gold", true, true, &[], "linux", "");
    assert!(
        w.contains("installed on heart-of-gold") && w.contains("curl -fsSL https://claude.ai/install.sh") && !w.contains("brew"),
        "host none: {w}"
    );
}

#[test]
fn test_disp_warn_names_failure() {
    let login = "Claude is not logged in on heart-of-gold.";
    assert_eq!(dispatcher_warning("heart-of-gold", true, true, &["claude".into()], "darwin", login), login);
    let ssh = "could not reach heart-of-gold to look for Claude: Permission denied";
    let w = dispatcher_warning("heart-of-gold", true, true, &[], "darwin", ssh);
    assert!(w == ssh && !w.contains("Install"), "ssh failed: {w}");
}

#[test]
fn test_disp_agents_keeps_check_error() {
    let denied = "could not reach heart-of-gold to look for Claude: Permission denied";
    let res = found_agents(|p| if p == "claude" { Err(denied) } else { Ok(String::new()) });
    assert_eq!(res, Err(Some(denied)));
    let res = found_agents(|p| if p == "codex" { Ok("/usr/local/bin/codex".into()) } else { Err(denied) });
    assert_eq!(res, Ok(vec!["codex".to_string()]));
    let res = found_agents(|_| Ok::<_, &str>(String::new()));
    assert_eq!(res, Ok(vec![]));
}
