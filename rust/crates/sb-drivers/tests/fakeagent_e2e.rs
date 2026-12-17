//! End-to-end integration tests driving `sb-fakeagent` through `Factory`
//! (`sb_core::traits::DriverFactory`) + `Driver` + `Arc<Hub>` + `Arc<Agent>`.

use sb_core::agent::{Agent, Snapshot};
use sb_core::hub::Hub;
use sb_core::types::{EntryKind, Meta, State};
use sb_drivers::driver::{claude_transcript_file_local, DriverHooks, Factory};
use sb_drivers::lifecycle;
use sb_drivers::local_host::LocalHosts;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

fn fakeagent_bin() -> &'static PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let exe = std::env::current_exe().unwrap();
        let target_dir = exe.parent().unwrap().parent().unwrap();
        let bin = target_dir.join("sb-fakeagent");
        if !bin.exists() {
            let st = Command::new("cargo")
                .args(["build", "-p", "sb-fakeagent"])
                .status()
                .expect("cargo build -p sb-fakeagent");
            assert!(st.success(), "building sb-fakeagent failed");
        }
        assert!(bin.exists(), "sb-fakeagent binary missing at {}", bin.display());
        bin
    })
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sb-e2e-{tag}-{}-{}", std::process::id(), sb_drivers::util::new_id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn wait_for(a: &Arc<Agent>, what: &str, pred: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let s = a.snapshot();
        if pred(&s) {
            return s;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: state={:?}, err={:?}, entries={:?}, pending={:?}",
            s.state,
            s.err,
            s.entries.iter().map(|e| (&e.kind, &e.tool, &e.text)).collect::<Vec<_>>(),
            s.pending
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Minimal HTTP server that answers `tools/list` with 200 OK (handles multiple turns).
fn start_mock_mcp(turns: usize) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp/testtok", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for _ in 0..turns {
            let (mut s, _) = listener.accept().unwrap();
            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            let mut header_end = None;
            let mut content_len = 0usize;
            loop {
                let n = s.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
                if header_end.is_none() {
                    if let Some(pos) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        for line in String::from_utf8_lossy(&req[..pos]).lines() {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.eq_ignore_ascii_case("content-length") {
                                    content_len = v.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                }
                if let Some(end) = header_end {
                    if req.len() >= end + content_len {
                        break;
                    }
                }
            }
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
            seen.push(String::from_utf8_lossy(&req).into_owned());
        }
        seen
    });
    (url, handle)
}

#[test]
fn claude_fakeagent_full_session_lifecycle_through_driver_and_hub() {
    let dir = tmp_dir("claude-e2e");
    let mcp_cfg = dir.join("mcp.json");
    let (mcp_url, mcp_srv) = start_mock_mcp(2);
    std::fs::write(&mcp_cfg, format!(r#"{{"mcpServers":{{"switchboard":{{"url":"{mcp_url}"}}}}}}"#)).unwrap();

    let mut bins = BTreeMap::new();
    bins.insert("claude".into(), fakeagent_bin().to_string_lossy().into_owned());
    let hub = Hub::new(bins, "");
    hub.install_hosts(LocalHosts::new(&hub));
    let cfg_path = mcp_cfg.to_string_lossy().into_owned();
    let hooks = DriverHooks {
        mcp_args: Some(Arc::new(move |_| vec!["--mcp-config".into(), cfg_path.clone()])),
        ..Default::default()
    };
    hub.install_drivers(Arc::new(Factory::with_hooks(&hub, hooks)));

    let a = lifecycle::new_agent(
        &hub,
        Meta { title: "e2e-claude".into(), cwd: dir.to_string_lossy().into_owned(), mode: "default".into(), ..Default::default() },
    );
    assert!(a.drv().steers_mid_turn(), "ClaudeDriver must support mid-turn steering");

    // Turn 1: send prompt -> fakeagent writes remote-edit.txt, emits Write tool_use/tool_result,
    // asks permission for Bash "make test".
    lifecycle::send(&a, "Fix the bug");
    let s = wait_for(&a, "permission prompt", |s| s.state == State::NeedsYou && s.pending.len() == 1);
    assert_eq!(s.pending[0].tool, "Bash");
    assert_eq!(s.pending[0].summary, "make test");
    assert_eq!(s.pending[0].req_id, "r1");
    assert!(s.meta.launched);
    // Verify Write tool entry & diff were recorded.
    let write_entry = s.entries.iter().find(|e| e.kind == EntryKind::Tool && e.tool == "Write").expect("Write tool entry");
    assert!(!write_entry.diff.is_empty(), "expected Write edit diff");

    // Allow the permission prompt -> turn 1 completes.
    assert!(lifecycle::answer(&a, "r1", true, false, &BTreeMap::new()));
    let s = wait_for(&a, "turn 1 done", |s| s.state == State::Done);
    let reply = s.entries.iter().rev().find(|e| e.kind == EntryKind::Assistant).expect("assistant reply");
    assert!(reply.text.starts_with("decision allow on "), "{:?}", reply.text);
    assert!(reply.text.ends_with(", tool server ok"), "{:?}", reply.text);
    assert!((s.cost - 0.25).abs() < 1e-9, "cost={}", s.cost);
    assert!(std::fs::read_to_string(dir.join("remote-edit.txt")).unwrap().starts_with("edit 1 on "));

    // Live control requests while running.
    lifecycle::set_mode(&a, "acceptEdits");
    lifecycle::set_effort(&a, "high");
    assert_eq!(a.meta().mode, "acceptEdits");
    assert_eq!(a.meta().effort, "high");

    // Turn 2 on the same live process: deny the permission prompt!
    lifecycle::send(&a, "Try another change");
    let s = wait_for(&a, "turn 2 permission prompt", |s| s.state == State::NeedsYou && s.pending.len() == 1);
    assert_eq!(s.pending[0].req_id, "r2");
    assert!(lifecycle::answer(&a, "r2", false, false, &BTreeMap::new()));
    let s = wait_for(&a, "turn 2 done", |s| s.state == State::Done);
    let reply2 = s.entries.iter().rev().find(|e| e.kind == EntryKind::Assistant).expect("second reply");
    assert!(reply2.text.starts_with("decision deny on "), "{:?}", reply2.text);
    assert!(reply2.text.ends_with(", tool server ok"), "{:?}", reply2.text);
    assert!(std::fs::read_to_string(dir.join("remote-edit.txt")).unwrap().starts_with("edit 2 on "));

    // Verify both MCP calls reached the mock server.
    let reqs = mcp_srv.join().unwrap();
    assert_eq!(reqs.len(), 2);
    assert!(reqs.iter().all(|r| r.contains("tools/list")));

    // Stop the session -> process exits and --mcp-config temp file is cleaned up!
    lifecycle::stop(&a);
    wait_for(&a, "session ended", |s| s.state == State::Ended && !a.running());
    let deadline = Instant::now() + Duration::from_secs(3);
    while mcp_cfg.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(!mcp_cfg.exists(), "local --mcp-config file should be removed after exit");

    // Test history replay from a local Claude transcript file on a resumed session.
    let resumed_id = sb_drivers::util::new_id();
    let resumed = lifecycle::new_agent(
        &hub,
        Meta {
            id: resumed_id.clone(),
            title: "resumed".into(),
            cwd: dir.to_string_lossy().into_owned(),
            launched: true,
            ..Default::default()
        },
    );
    let tx_path = PathBuf::from(claude_transcript_file_local(Some(&hub), &resumed.meta()));
    std::fs::create_dir_all(tx_path.parent().unwrap()).unwrap();
    std::fs::write(
        &tx_path,
        concat!(
            r#"{"type":"user","timestamp":"2026-01-01T00:00:00Z","message":{"role":"user","content":"Earlier prompt"}}"#, "\n",
            r#"{"type":"assistant","timestamp":"2026-01-01T00:00:02Z","message":{"content":[{"type":"text","text":"Earlier reply"}]}}"#, "\n",
        ),
    )
    .unwrap();
    resumed.drv().history(&resumed);
    let rs = resumed.snapshot();
    assert_eq!(rs.entries.len(), 2);
    assert_eq!(rs.entries[0].kind, EntryKind::User);
    assert_eq!(rs.entries[0].text, "Earlier prompt");
    assert_eq!(rs.entries[1].kind, EntryKind::Assistant);
    assert_eq!(rs.entries[1].text, "Earlier reply");
    let _ = std::fs::remove_file(&tx_path);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn codex_fakeagent_full_session_lifecycle_through_driver_and_hub() {
    let dir = tmp_dir("codex-e2e");
    // Copy sb-fakeagent under the basename "codex" so it speaks the codex app-server protocol.
    let codex_bin = dir.join("codex");
    std::fs::copy(fakeagent_bin(), &codex_bin).unwrap();

    let (mcp_url, mcp_srv) = start_mock_mcp(1);
    let mut bins = BTreeMap::new();
    bins.insert("codex".into(), codex_bin.to_string_lossy().into_owned());
    let hub = Hub::new(bins, "");
    hub.install_hosts(LocalHosts::new(&hub));
    let url2 = mcp_url.clone();
    let hooks = DriverHooks {
        mcp_url: Some(Arc::new(move |_| url2.clone())),
        ..Default::default()
    };
    hub.install_drivers(Arc::new(Factory::with_hooks(&hub, hooks)));

    let a = lifecycle::new_agent(
        &hub,
        Meta {
            title: "e2e-codex".into(),
            provider: "codex".into(),
            cwd: dir.to_string_lossy().into_owned(),
            mode: "default".into(),
            ..Default::default()
        },
    );
    assert!(!a.drv().steers_mid_turn(), "CodexDriver queues mid-turn messages");

    lifecycle::send(&a, "Run the tests");
    let s = wait_for(&a, "codex approval prompt", |s| s.state == State::NeedsYou && s.pending.len() == 1);
    assert_eq!(s.meta.thread, "th1");
    assert_eq!(s.pending[0].tool, "Bash");
    assert_eq!(s.pending[0].summary, "make test");
    assert!(s.pending[0].can_always);
    assert!(s.cost_unknown);

    // Approve for session -> acceptForSession.
    let req_id = s.pending[0].req_id.clone();
    assert!(lifecycle::answer(&a, &req_id, true, true, &BTreeMap::new()));
    let s = wait_for(&a, "codex turn done", |s| s.state == State::Done);
    let reply = s.entries.iter().rev().find(|e| e.kind == EntryKind::Assistant).expect("codex reply");
    assert!(reply.text.starts_with("decision acceptForSession on "), "{:?}", reply.text);
    assert!(reply.text.contains("tool server ok"), "{:?}", reply.text);
    assert!(reply.text.ends_with("sandbox workspace-write"), "{:?}", reply.text);
    assert!(Path::new(&dir).join("remote-edit.txt").exists());
    assert!(mcp_srv.join().unwrap()[0].contains("tools/list"));

    lifecycle::stop(&a);
    wait_for(&a, "codex stopped", |s| s.state == State::Ended && !a.running());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn core_hub_new_session_drives_claude_fakeagent_end_to_end() {
    let dir = tmp_dir("core-claude-e2e");
    let mut bins = BTreeMap::new();
    bins.insert("claude".into(), fakeagent_bin().to_string_lossy().into_owned());
    let hub = Hub::new(bins, "");
    hub.install_hosts(LocalHosts::new(&hub));
    hub.install_drivers(Arc::new(Factory::new(&hub)));

    let a = hub
        .new_session(
            Meta {
                title: "core-e2e".into(),
                cwd: dir.to_string_lossy().into_owned(),
                mode: "default".into(),
                ..Default::default()
            },
            false,
        )
        .expect("Hub::new_session");

    a.send("Fix via sb-core");
    let s = wait_for(&a, "core permission prompt", |s| s.state == State::NeedsYou && s.pending.len() == 1);
    assert_eq!(s.pending[0].tool, "Bash");
    assert!(a.answer(&s.pending[0].req_id, true, false, &BTreeMap::new()));

    let s = wait_for(&a, "core turn done", |s| s.state == State::Done);
    let reply = s.entries.iter().rev().find(|e| e.kind == EntryKind::Assistant).expect("assistant reply");
    assert!(reply.text.starts_with("decision allow on "), "{:?}", reply.text);
    assert!((s.cost - 0.25).abs() < 1e-9, "cost={}", s.cost);

    a.stop();
    wait_for(&a, "core session ended", |s| s.state == State::Ended && !a.running());
    let _ = std::fs::remove_dir_all(&dir);
}
