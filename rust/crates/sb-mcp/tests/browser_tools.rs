use sb_browser::BrowserHost;
use sb_mcp::browser::call_browser_tool;
use serde_json::{json, Map, Value};
use std::sync::Arc;

fn args(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

#[test]
fn the_browser_refuses_remote_sessions_and_missing_arguments_before_starting() {
    let host: BrowserHost<u32> = BrowserHost::new(None, Arc::new(|_: &u32| {}));
    assert_eq!(
        call_browser_tool(&host, &1, false, "browser_navigate", &args(json!({"url": "https://example.com"}))).unwrap_err(),
        "the browser is only available to sessions on this machine"
    );
    assert_eq!(
        call_browser_tool(&host, &1, true, "browser_type", &args(json!({"ref": "e3", "txt": "hi"}))).unwrap_err(),
        "browser_type needs text, so nothing was done; it has no parameter txt"
    );
    assert!(host.existing(&1).is_none(), "a refused call opened a tab");
}
