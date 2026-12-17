//! Port of mcp_argv_test.go.

mod common;

use common::{rpc, settled_dir, tool_names, wall_session};
use sb_core::hub::Hub;
use sb_core::traits::McpServer as CoreMcpServer;
use sb_core::types::Meta;
use sb_mcp::hub::HubMcp;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

fn mcp_config_file(args: &[String]) -> (String, String) {
    let i = args.iter().position(|a| a == "--mcp-config").expect("no --mcp-config");
    let p = args[i + 1].clone();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perm = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(perm, 0o600, "the MCP config is {perm:o}, want 600");
    }
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let url = cfg["mcpServers"]["switchboard"]["url"].as_str().unwrap().to_string();
    (p, url)
}

#[test]
fn test_tool_server_urls_stay_out_of_argv_and_the_config_file_goes_on_first_use() {
    let h = Hub::new(BTreeMap::new(), "");
    let td = settled_dir();
    let arthur = wall_session(&h, Meta { title: "Arthur Dent".into(), cwd: td.path().to_string_lossy().into(), ..Default::default() });
    let m = HubMcp::with_base(&h, "http://x/mcp/", "disp");
    h.install_mcp(m.clone());

    for (name, argv) in [("session", m.session_mcp_args(&arthur)), ("dispatcher", m.dispatcher_mcp_args())] {
        let joined = argv.join(" ");
        assert!(!joined.contains("http://x/mcp/"), "the {name}'s tool server URL is in argv: {joined}");
        let (p, url) = mcp_config_file(&argv);
        assert!(url.starts_with("http://x/mcp/"), "the {name}'s config file has url {url:?}");
        let r = rpc(&m, url.trim_start_matches("http://x"), "tools/list", Value::Null);
        assert!(!tool_names(&r).is_empty(), "the {name}'s URL from the file does not answer: {r}");
        assert!(!Path::new(&p).exists(), "the {name}'s config file is still there after its first request");
    }
}

#[test]
fn test_each_launch_gets_a_fresh_token_and_the_last_one_stops_working() {
    let h = Hub::new(BTreeMap::new(), "");
    let td = settled_dir();
    let ford = wall_session(&h, Meta { title: "Ford Prefect".into(), cwd: td.path().to_string_lossy().into(), ..Default::default() });
    let m = HubMcp::with_base(&h, "http://x/mcp/", "disp");
    h.install_mcp(m.clone());

    let first = m.session_mcp_url(&ford).trim_start_matches("http://x").to_string();
    let second = m.session_mcp_url(&ford).trim_start_matches("http://x").to_string();
    assert_ne!(first, second, "two launches got the same token");
    assert_eq!(rpc(&m, &first, "tools/list", Value::Null)["status"], 404, "the earlier launch's token still answers");
    assert!(!tool_names(&rpc(&m, &second, "tools/list", Value::Null)).is_empty(), "the current launch's token does not answer");

    // Verify sb_core::traits::McpServer contract: token for session vs dispatcher and forget.
    assert_eq!(CoreMcpServer::token(m.as_ref(), &ford).len(), 32);
    assert_eq!(CoreMcpServer::token(m.as_ref(), &h.dispatcher), "");

    let (p1, d1) = mcp_config_file(&m.dispatcher_mcp_args());
    let (p2, d2) = mcp_config_file(&m.dispatcher_mcp_args());
    let _ = std::fs::remove_file(&p1);
    let _ = std::fs::remove_file(&p2);
    assert_ne!(d1, d2, "two dispatcher launches got the same token");
    assert_eq!(
        rpc(&m, d1.trim_start_matches("http://x"), "tools/list", Value::Null)["status"],
        404,
        "the earlier dispatcher token still answers"
    );
}
