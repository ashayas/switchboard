//! browser_tools.go `callBrowserTool`: the browser_* tools a local session
//! calls, served by sb-browser.

use crate::args::missing_args;
use crate::defs::browser_tool_defs;
use crate::server::{text_content, ToolResult};
use sb_browser::{png_content, BrowserHost};
use serde_json::{Map, Value};
use std::hash::Hash;

/// Runs browser tool `name` for the session `key`. `allowed` is
/// `browserAllowed(meta)`: the session runs on this machine, not a host or cloud.
pub fn call_browser_tool<K: Eq + Hash + Clone + Send + Sync + 'static>(
    host: &BrowserHost<K>,
    key: &K,
    allowed: bool,
    name: &str,
    args: &Map<String, Value>,
) -> ToolResult {
    if !allowed {
        return Err("the browser is only available to sessions on this machine".into());
    }
    missing_args(&browser_tool_defs(), name, args)?;
    let (sb, started) = host.session(key);
    started.map_err(|e| e.to_string())?;
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let text = match name {
        "browser_navigate" => sb.navigate(&s("url")),
        "browser_snapshot" => sb.snapshot(),
        "browser_click" => sb.click(&s("ref")),
        "browser_type" => {
            let submit = args.get("submit").and_then(Value::as_bool).unwrap_or(false);
            sb.type_text(&s("ref"), &s("text"), submit)
        }
        "browser_screenshot" => {
            let png = sb.screenshot().map_err(|e| e.to_string())?;
            return Ok(vec![png_content(&png)]);
        }
        "browser_console" => Ok(sb.console()),
        "browser_back" => sb.back(),
        _ => return Err(format!("unknown tool {name}")),
    }
    .map_err(|e| e.to_string())?;
    Ok(vec![text_content(&text)])
}
