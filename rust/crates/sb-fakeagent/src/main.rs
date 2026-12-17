//! Port of `testdata/fakeagent`: a stand-in for the `claude` and `codex`
//! CLIs. Run it under the name `codex` (symlink or copy) to get the codex
//! app-server protocol; under any other name it speaks claude stream-json.

use serde_json::{json, Map, Value};
use std::io::{BufRead, BufWriter, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

struct Io {
    lines: std::io::Lines<std::io::StdinLock<'static>>,
    out: BufWriter<std::io::Stdout>,
}

impl Io {
    /// Reads one JSON line. Exits on end of input, like the Go fake.
    /// A line that is not a JSON object reads as an empty object.
    fn read(&mut self) -> Map<String, Value> {
        match self.lines.next() {
            Some(Ok(line)) => match serde_json::from_str::<Value>(&line) {
                Ok(Value::Object(m)) => m,
                _ => Map::new(),
            },
            _ => std::process::exit(0),
        }
    }

    fn write(&mut self, v: Value) {
        let mut b = serde_json::to_vec(&v).unwrap_or_default();
        b.push(b'\n');
        let _ = self.out.write_all(&b);
        let _ = self.out.flush();
    }

    fn until(&mut self, method: &str) -> Map<String, Value> {
        loop {
            let m = self.read();
            if m.get("method").and_then(Value::as_str) == Some(method) {
                return m;
            }
        }
    }
}

fn main() {
    let mut io = Io {
        lines: std::io::stdin().lock().lines(),
        out: BufWriter::new(std::io::stdout()),
    };
    let args: Vec<String> = std::env::args().collect();
    let base = args
        .first()
        .map(|a| {
            std::path::Path::new(a)
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
        .unwrap_or_default();
    if base == "codex" {
        codex(&mut io, &args);
    } else {
        claude(&mut io, &args);
    }
}

/// POSTs a tools/list call to the MCP url and says whether it answered 200.
fn tool_server(url: &str) -> String {
    if url.is_empty() {
        return "no tool server".into();
    }
    match post_status(url, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#) {
        Err(_) => "tool server unreachable".into(),
        Ok(200) => "tool server ok".into(),
        Ok(code) => format!("tool server status {code}"),
    }
}

/// A minimal HTTP/1.1 POST over plain TCP, returning the status code.
fn post_status(url: &str, body: &str) -> std::io::Result<u16> {
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad url");
    let rest = url.strip_prefix("http://").ok_or_else(bad)?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let addr = if hostport.contains(':') && !hostport.ends_with(']') {
        hostport.to_string()
    } else {
        format!("{hostport}:80")
    };
    let timeout = Duration::from_secs(10);
    let sock = std::net::ToSocketAddrs::to_socket_addrs(&addr)?
        .next()
        .ok_or_else(bad)?;
    let mut s = TcpStream::connect_timeout(&sock, timeout)?;
    s.set_read_timeout(Some(timeout))?;
    s.set_write_timeout(Some(timeout))?;
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {hostport}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes())?;
    s.flush()?;
    let mut head = Vec::new();
    let mut buf = [0u8; 512];
    while !head.windows(2).any(|w| w == b"\r\n") {
        let n = s.read(&mut buf)?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
    }
    let line = String::from_utf8_lossy(&head);
    line.split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or_else(bad)
}

fn claude_tool_url(args: &[String]) -> String {
    for (i, a) in args.iter().enumerate() {
        if a == "--mcp-config" && i + 1 < args.len() {
            let Ok(b) = std::fs::read(&args[i + 1]) else {
                return String::new();
            };
            let cfg: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
            return cfg["mcpServers"]["switchboard"]["url"]
                .as_str()
                .unwrap_or_default()
                .to_string();
        }
    }
    String::new()
}

fn edit(n: i64) {
    let _ = std::fs::write("remote-edit.txt", format!("edit {n} on {}\n", hostname()));
}

fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most buf.len() bytes into buf.
    let rc = unsafe { gethostname(buf.as_mut_ptr() as *mut _, buf.len()) };
    if rc != 0 {
        return String::new();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

extern "C" {
    fn gethostname(name: *mut std::ffi::c_char, len: usize) -> std::ffi::c_int;
}

/// Formats a JSON value the way Go's `%v` prints an `any` from json.Unmarshal.
fn go_v(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "<nil>".into(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn claude(f: &mut Io, args: &[String]) {
    let replay = args.iter().any(|a| a == "--replay-user-messages");
    f.write(json!({"type": "system", "subtype": "init"}));
    let mut turn = 0i64;
    loop {
        let m = f.read();
        if m.get("type").and_then(Value::as_str) == Some("control_request") {
            let mut resp = json!({});
            if m.get("request").and_then(|r| r.get("subtype")).and_then(Value::as_str)
                == Some("initialize")
            {
                resp = json!({
                    "commands": [{"name": "remote-only", "description": "A command on the host (project)"}],
                    "models": [{"value": "host-model"}],
                });
            }
            f.write(json!({"type": "control_response", "response": {
                "subtype": "success",
                "request_id": m.get("request_id").cloned().unwrap_or(Value::Null),
                "response": resp,
            }}));
            continue;
        }
        if m.get("type").and_then(Value::as_str) != Some("user") {
            continue;
        }
        if replay {
            f.write(json!({
                "type": "user",
                "isReplay": true,
                "message": m.get("message").cloned().unwrap_or(Value::Null),
            }));
        }
        turn += 1;
        edit(turn);
        f.write(json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": format!("e{turn}"), "name": "Write",
             "input": {"file_path": "remote-edit.txt", "content": "x"}}]}}));
        f.write(json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": format!("e{turn}"), "content": "ok"}]}}));
        f.write(json!({"type": "control_request", "request_id": format!("r{turn}"), "request": {
            "subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "make test"}}}));
        let inner = loop {
            let resp = f.read();
            if resp.get("type").and_then(Value::as_str) == Some("control_response") {
                break resp
                    .get("response")
                    .and_then(|r| r.get("response"))
                    .cloned()
                    .unwrap_or(Value::Null);
            }
        };
        let text = format!(
            "decision {} on {}, {}",
            go_v(inner.get("behavior")),
            hostname(),
            tool_server(&claude_tool_url(args))
        );
        f.write(json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}}));
        f.write(json!({"type": "result", "subtype": "success", "total_cost_usd": 0.25}));
    }
}

fn codex(f: &mut Io, args: &[String]) {
    if args.get(1).map(String::as_str) != Some("app-server") {
        std::process::exit(2);
    }
    fn reply(f: &mut Io, m: &Map<String, Value>, result: Value) {
        f.write(json!({"id": m.get("id").cloned().unwrap_or(Value::Null), "result": result}));
    }
    let (mut url, mut sandbox) = (String::new(), String::new());
    let init = f.until("initialize");
    reply(f, &init, json!({"userAgent": "fake"}));
    loop {
        let m = f.read();
        match m.get("method").and_then(Value::as_str).unwrap_or("") {
            "account/read" => reply(
                f,
                &m,
                json!({"account": {"type": "chatgpt"}, "requiresOpenaiAuth": true}),
            ),
            "model/list" => reply(
                f,
                &m,
                json!({"data": [{"model": "host-codex", "isDefault": true}]}),
            ),
            "account/rateLimits/read" => reply(f, &m, json!({"rateLimits": {}})),
            "thread/start" | "thread/resume" => {
                let params = m.get("params").cloned().unwrap_or(Value::Null);
                sandbox = params["sandbox"].as_str().unwrap_or_default().to_string();
                url = params["config"]["mcp_servers"]["switchboard"]["url"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                reply(f, &m, json!({"thread": {"id": "th1"}}));
            }
            "turn/start" => {
                reply(f, &m, json!({"turn": {"id": "tu1", "status": "inProgress"}}));
                let note = |f: &mut Io, method: &str, mut params: Value| {
                    params["threadId"] = json!("th1");
                    params["turnId"] = json!("tu1");
                    f.write(json!({"method": method, "params": params}));
                };
                note(f, "turn/started", json!({"turn": {"id": "tu1"}}));
                edit(1);
                f.write(json!({"id": 0, "method": "item/commandExecution/requestApproval", "params": {
                    "threadId": "th1", "turnId": "tu1", "itemId": "c1", "command": "make test"}}));
                let res = loop {
                    let resp = f.read();
                    let no_method = matches!(resp.get("method"), None | Some(Value::Null));
                    let has_id = !matches!(resp.get("id"), None | Some(Value::Null));
                    if no_method && has_id {
                        break resp.get("result").cloned().unwrap_or(Value::Null);
                    }
                };
                let text = format!(
                    "decision {} on {}, {}, sandbox {}",
                    go_v(res.get("decision")),
                    hostname(),
                    tool_server(&url),
                    sandbox
                )
                .trim()
                .to_string();
                note(
                    f,
                    "item/completed",
                    json!({"item": {"type": "agentMessage", "id": "m1", "text": text}}),
                );
                note(
                    f,
                    "turn/completed",
                    json!({"turn": {"id": "tu1", "status": "completed"}}),
                );
            }
            _ => {}
        }
    }
}
