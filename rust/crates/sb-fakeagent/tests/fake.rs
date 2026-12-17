use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};

fn run(bin: &std::path::Path, args: &[&str], dir: &std::path::Path, input: &[&str]) -> Vec<serde_json::Value> {
    let mut c = Command::new(bin)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = c.stdin.take().unwrap();
    for l in input {
        writeln!(stdin, "{l}").unwrap();
    }
    drop(stdin);
    let out = BufReader::new(c.stdout.take().unwrap());
    let lines = out.lines().map(|l| serde_json::from_str(&l.unwrap()).unwrap()).collect();
    assert!(c.wait().unwrap().success());
    lines
}

fn tmp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("sb-fakeagent-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// One-shot HTTP server that answers 200 and reports whether it was called.
fn tool_server() -> (String, std::thread::JoinHandle<String>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp/x", l.local_addr().unwrap());
    let h = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
        let mut req = Vec::new();
        let mut buf = [0u8; 4096];
        let mut content_len: Option<usize> = None;
        let mut header_end: Option<usize> = None;
        loop {
            let n = s.read(&mut buf).unwrap_or(0);
            if n == 0 {
                break;
            }
            req.extend_from_slice(&buf[..n]);
            if header_end.is_none() {
                if let Some(pos) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    let hdr = String::from_utf8_lossy(&req[..pos]);
                    for line in hdr.lines() {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.eq_ignore_ascii_case("content-length") {
                                content_len = v.trim().parse().ok();
                            }
                        }
                    }
                }
            }
            if let Some(end) = header_end {
                let want = content_len.unwrap_or(0);
                if req.len() >= end + want {
                    break;
                }
            }
        }
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
        String::from_utf8_lossy(&req).into_owned()
    });
    (url, h)
}

#[test]
fn claude_turn_asks_for_permission_and_reports_the_decision() {
    let dir = tmp("claude");
    let (url, srv) = tool_server();
    let cfg = dir.join("mcp.json");
    std::fs::write(&cfg, format!(r#"{{"mcpServers":{{"switchboard":{{"url":"{url}"}}}}}}"#)).unwrap();
    let out = run(
        std::path::Path::new(env!("CARGO_BIN_EXE_sb-fakeagent")),
        &["--mcp-config", cfg.to_str().unwrap()],
        &dir,
        &[
            r#"{"type":"control_request","request_id":"i1","request":{"subtype":"initialize"}}"#,
            r#"{"type":"user","message":{"role":"user","content":"hi"}}"#,
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"r1","response":{"behavior":"deny"}}}"#,
        ],
    );
    assert_eq!(out[0]["type"], "system");
    assert_eq!(out[1]["response"]["request_id"], "i1");
    assert_eq!(out[1]["response"]["response"]["models"][0]["value"], "host-model");
    assert_eq!(out[4]["request"]["subtype"], "can_use_tool");
    let text = out[5]["message"]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("decision deny on "), "{text}");
    assert!(text.ends_with(", tool server ok"), "{text}");
    assert_eq!(out[6]["total_cost_usd"], 0.25);
    assert!(srv.join().unwrap().contains("tools/list"));
    assert!(std::fs::read_to_string(dir.join("remote-edit.txt")).unwrap().starts_with("edit 1 on "));
}

#[test]
fn codex_app_server_turn_reports_decision_and_sandbox() {
    let dir = tmp("codex");
    let bin = dir.join("codex");
    std::fs::copy(env!("CARGO_BIN_EXE_sb-fakeagent"), &bin).unwrap();
    let out = run(
        &bin,
        &["app-server"],
        &dir,
        &[
            r#"{"id":1,"method":"initialize"}"#,
            r#"{"method":"initialized"}"#,
            r#"{"id":2,"method":"account/read"}"#,
            r#"{"id":3,"method":"thread/start","params":{"sandbox":"workspace-write"}}"#,
            r#"{"id":4,"method":"turn/start"}"#,
            r#"{"id":0,"result":{"decision":"acceptForSession"}}"#,
        ],
    );
    assert_eq!(out[0]["result"]["userAgent"], "fake");
    assert_eq!(out[1]["result"]["requiresOpenaiAuth"], true);
    assert_eq!(out[2]["result"]["thread"]["id"], "th1");
    let item = out.iter().find(|m| m["method"] == "item/completed").unwrap();
    let text = item["params"]["item"]["text"].as_str().unwrap();
    assert!(text.starts_with("decision acceptForSession on "), "{text}");
    assert!(text.ends_with("no tool server, sandbox workspace-write"), "{text}");
    assert_eq!(out.last().unwrap()["method"], "turn/completed");
}

#[test]
fn codex_without_app_server_exits_2() {
    let dir = tmp("codex2");
    let bin = dir.join("codex");
    std::fs::copy(env!("CARGO_BIN_EXE_sb-fakeagent"), &bin).unwrap();
    let st = Command::new(&bin).stdin(Stdio::null()).status().unwrap();
    assert_eq!(st.code(), Some(2));
}
