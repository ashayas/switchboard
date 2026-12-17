//! The tool server's transport: tokens, config files and JSON-RPC framing,
//! with a stand-in handler (the Hub-backed tests live in the ported Go tests).

use sb_mcp::server::text_content;
use sb_mcp::{args, defs, CallCtx, Handler, Listener, McpServer, ToolResult};
use serde_json::{json, Map, Value};
use std::io::{Read, Write};
use std::sync::Arc;

struct Agent {
    title: String,
}

struct Tools;

impl Handler<Arc<Agent>> for Tools {
    fn tools_list(&self, session: Option<&Arc<Agent>>) -> Vec<Value> {
        match session {
            Some(_) => defs::session_tools_for(true, false),
            None => defs::dispatcher_tools(),
        }
    }
    fn call_tool(&self, _: &CallCtx, session: Option<&Arc<Agent>>, name: &str, args: Map<String, Value>) -> ToolResult {
        if session.is_none() {
            args::missing_args(&defs::dispatcher_tools(), name, &args)?;
        }
        match name {
            "whoami" => Ok(vec![text_content(session.map(|a| a.title.as_str()).unwrap_or("dispatcher"))]),
            _ => Err(format!("unknown tool {name}")),
        }
    }
}

fn server() -> McpServer<Arc<Agent>> {
    let m = McpServer::new("http://x/mcp/", "disp");
    m.set_handler(Arc::new(Tools));
    m
}

fn rpc(m: &McpServer<Arc<Agent>>, path: &str, method: &str, params: Value) -> Value {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
    let r = m.serve("POST", path, body.as_bytes());
    if r.status != 200 {
        return json!({"status": r.status});
    }
    r.json()
}

fn tool_names(r: &Value) -> Vec<String> {
    r["result"]["tools"].as_array().map(|a| a.iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()).unwrap_or_default()
}

fn path_of(url: &str) -> String {
    url.trim_start_matches("http://x").to_string()
}

fn config_file(args: &[String]) -> (String, String) {
    let i = args.iter().position(|a| a == "--mcp-config").expect("--mcp-config");
    let p = args[i + 1].clone();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the MCP config is {mode:o}, want 600");
    }
    let cfg: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    (p, cfg["mcpServers"]["switchboard"]["url"].as_str().unwrap().to_string())
}

#[test]
fn config_files_hold_the_url_and_go_on_first_use() {
    let m = server();
    let ford = Arc::new(Agent { title: "Ford".into() });
    for who in [Some(&ford), None] {
        let url = m.launch_url(who);
        let argv = m.config_args(&url);
        assert!(!argv.join(" ").contains("http://x/mcp/"), "URL in argv: {argv:?}");
        let (p, got) = config_file(&argv);
        assert_eq!(got, url);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), format!(r#"{{"mcpServers":{{"switchboard":{{"type":"http","url":"{url}"}}}}}}"#));
        assert!(!tool_names(&rpc(&m, &path_of(&url), "tools/list", Value::Null)).is_empty());
        assert!(!std::path::Path::new(&p).exists(), "config file still there after first request");
    }
}

#[test]
fn each_launch_gets_a_fresh_token_and_the_last_one_stops_working() {
    let m = server();
    let ford = Arc::new(Agent { title: "Ford".into() });
    let first = path_of(&m.launch_url(Some(&ford)));
    let second = path_of(&m.launch_url(Some(&ford)));
    assert_ne!(first, second);
    assert_eq!(rpc(&m, &first, "tools/list", Value::Null)["status"], 404);
    assert!(!tool_names(&rpc(&m, &second, "tools/list", Value::Null)).is_empty());
    assert_eq!(m.token_of(&ford).len(), 32);
    assert_eq!(path_of(&m.session_url(&ford)), second, "session_url keeps the current token");

    let d1 = path_of(&m.launch_url(None));
    let d2 = path_of(&m.launch_url(None));
    assert_ne!(d1, d2);
    assert_eq!(rpc(&m, &d1, "tools/list", Value::Null)["status"], 404);
    assert_eq!(rpc(&m, "/mcp/disp", "tools/list", Value::Null)["status"], 404);
    assert!(tool_names(&rpc(&m, &d2, "tools/list", Value::Null)).contains(&"stop_session".to_string()));
}

#[test]
fn a_kept_token_survives_and_forget_drops_it() {
    let m = server();
    let arthur = Arc::new(Agent { title: "Arthur".into() });
    let old = path_of(&m.session_url(&arthur));
    let saved = "0123456789abcdef0123456789abcdef";
    m.keep_token(&arthur, "short");
    assert_eq!(path_of(&m.session_url(&arthur)), old, "a malformed token is ignored");
    m.keep_token(&arthur, saved);
    assert_eq!(rpc(&m, &old, "ping", Value::Null)["status"], 404);
    assert_eq!(rpc(&m, &format!("/mcp/{saved}"), "ping", Value::Null)["result"], json!({}));
    m.forget(&arthur);
    assert_eq!(rpc(&m, &format!("/mcp/{saved}"), "ping", Value::Null)["status"], 404);
    assert_eq!(m.token_of(&arthur), "");
}

#[test]
fn the_dispatcher_and_sessions_see_their_own_tools_and_identity() {
    let m = server();
    let arthur = Arc::new(Agent { title: "Arthur".into() });
    let s = path_of(&m.session_url(&arthur));
    let call = |path: &str, name: &str, args: Value| rpc(&m, path, "tools/call", json!({"name": name, "arguments": args}));
    assert_eq!(call(&s, "whoami", json!({}))["result"]["content"][0]["text"], "Arthur");
    assert_eq!(call("/mcp/disp", "whoami", json!({}))["result"]["content"][0]["text"], "dispatcher");
    let r = call("/mcp/disp", "rename_session", json!({"session": "Arthur", "name": "x", "title": " "}));
    assert_eq!(r["result"]["isError"], true);
    assert_eq!(r["result"]["content"][0]["text"], "rename_session needs title, so nothing was done; it has no parameter name");
    let sess = tool_names(&rpc(&m, &s, "tools/list", Value::Null));
    assert!(sess.contains(&"browser_navigate".to_string()) && !sess.contains(&"stop_session".to_string()));
}

#[test]
fn json_rpc_framing_matches_go() {
    let m = server();
    let body = |b: &str| m.serve("POST", "/mcp/disp", b.as_bytes());

    let r = body(r#"{"jsonrpc":"2.0","id":7,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#);
    assert_eq!(r.status, 200);
    assert_eq!(r.content_type, Some("application/json"));
    assert_eq!(
        String::from_utf8(r.body).unwrap(),
        "{\"id\":7,\"jsonrpc\":\"2.0\",\"result\":{\"capabilities\":{\"tools\":{}},\"protocolVersion\":\"2024-11-05\",\"serverInfo\":{\"name\":\"switchboard\",\"version\":\"0.1\"}}}\n"
    );
    let r = body(r#"{"jsonrpc":"2.0","id":"a","method":"initialize"}"#);
    assert_eq!(r.json()["result"]["protocolVersion"], "2025-06-18");
    let r = body(r#"{"id":null,"METHOD":"nope"}"#);
    assert_eq!(String::from_utf8(r.body).unwrap(), "{\"error\":{\"code\":-32601,\"message\":\"method nope not found\"},\"id\":null,\"jsonrpc\":\"2.0\"}\n");
    assert_eq!(body(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).status, 202);
    let bad = body("{not json");
    assert_eq!((bad.status, bad.body.as_slice()), (400, &b"bad request\n"[..]));
    assert_eq!(body(r#"{"id":1,"method":"tools/call"}"#).json()["error"]["message"], "unexpected end of JSON input");
    assert_eq!(m.serve("GET", "/mcp/disp", b"").status, 405);
    assert_eq!(m.serve("POST", "/elsewhere", b"{}").status, 404);
    assert_eq!(m.serve("POST", "/mcp/", b"{}").status, 404);
    assert_eq!(m.serve("POST", "/mcp/disp", &vec![b' '; sb_mcp::server::MAX_BODY + 1]).status, 400);
}

#[test]
fn the_listener_answers_over_loopback_with_keep_alive() {
    let l: Listener<Arc<Agent>> = Listener::start().unwrap();
    l.server.set_handler(Arc::new(Tools));
    assert!(l.server.port() > 0);
    let url = l.server.launch_url(None);
    let path = url.split_once("127.0.0.1").unwrap().1.split_once('/').map(|x| format!("/{}", x.1)).unwrap();
    let mut c = std::net::TcpStream::connect(("127.0.0.1", l.server.port())).unwrap();
    for id in 1..=2 {
        let body = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"ping"}}"#);
        write!(c, "POST {path} HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 4096];
        while !got.ends_with(b"}\n") {
            let n = c.read(&mut buf).unwrap();
            assert!(n > 0, "connection closed");
            got.extend_from_slice(&buf[..n]);
        }
        let text = String::from_utf8_lossy(&got);
        assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "{text}");
        assert!(text.ends_with(&format!("{{\"id\":{id},\"jsonrpc\":\"2.0\",\"result\":{{}}}}\n")), "{text}");
    }
    let mut c = std::net::TcpStream::connect(("127.0.0.1", l.server.port())).unwrap();
    let body = r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#;
    write!(c, "POST {path} HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n", body.len()).unwrap();
    let mut out = String::new();
    c.read_to_string(&mut out).unwrap();
    assert!(out.contains("\"stop_session\""), "{out}");
}

#[test]
fn launch_argv_matches_go() {
    let d = args::dispatcher_tail("");
    assert_eq!(&d[..4], ["--name", "dispatcher", "--allowedTools", "mcp__switchboard"]);
    assert_eq!(d[5], defs::dispatcher_prompt());
    let s = args::session_tail(true, true, true, "OP");
    assert_eq!(s[1], format!("mcp__switchboard__show_widget,mcp__switchboard__annotate,mcp__switchboard__message_dispatcher,{},mcp__switchboard__memory", defs::browser_tool_names()));
    assert_eq!(s[3], format!("{} {}\n\nOP", defs::session_prompt(), defs::TWO_BROWSERS_PROMPT));
    let s = args::session_tail(false, true, false, "");
    assert_eq!(s[1], "mcp__switchboard__show_widget,mcp__switchboard__annotate,mcp__switchboard__message_dispatcher");
    assert_eq!(s[3], defs::session_prompt());
}
