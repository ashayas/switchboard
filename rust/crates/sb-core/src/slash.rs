//! Port of slash.go: slash-command completion for claude sessions.

use crate::accounts::account_env;
use crate::hub::Hub;
use crate::place::remote_home;
use crate::traits::HostSpec;
use anyhow::{anyhow, bail, Result};
use serde::Deserialize;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

pub use crate::types::SlashCmd;

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ClaudeModel {
    #[serde(default)]
    pub value: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ClaudeInit {
    #[serde(default)]
    pub commands: Vec<SlashCmd>,
    #[serde(default)]
    pub models: Vec<ClaudeModel>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ClaudeInitReplyInner {
    #[serde(default)]
    pub request_id: String,
    #[serde(default)]
    pub response: ClaudeInit,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ClaudeInitReply {
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub response: ClaudeInitReplyInner,
}

/// The initialize control request sent to `claude -p --input-format stream-json`.
pub fn claude_init_request() -> String {
    r#"{"request":{"subtype":"initialize"},"request_id":"commands","type":"control_request"}"#.to_string()
}

/// Whether a stream-json line is the reply to `claude_init_request`.
pub fn is_claude_init_reply(line: &[u8]) -> Option<ClaudeInit> {
    let m: ClaudeInitReply = serde_json::from_slice(line).ok()?;
    (m.kind == "control_response" && m.response.request_id == "commands").then_some(m.response.response)
}

impl Hub {
    /// Go `Hub.oneShot`: start a process, feed `lines`, return the first stdout
    /// line accepted by `pick`, or fail on exit/timeout.
    #[allow(clippy::too_many_arguments)]
    pub fn one_shot(
        &self,
        on: &str,
        env: &[String],
        argv: &[String],
        dir: &str,
        lines: &[String],
        timeout: Duration,
        pick: impl Fn(&[u8]) -> bool + Send + Sync + 'static,
    ) -> Result<Vec<u8>> {
        if argv.is_empty() {
            bail!("empty argv");
        }
        if let Some(host) = self.hosts().host_for(on) {
            let (tx, rx) = crossbeam_channel::bounded::<Vec<u8>>(1);
            let spec = HostSpec { argv: argv.to_vec(), dir: dir.to_string(), env: env.to_vec(), ..Default::default() };
            let p = host.start(
                spec,
                Box::new(move |line: &[u8]| {
                    if pick(line) {
                        let _ = tx.try_send(line.to_vec());
                    }
                }),
            )?;
            struct ProcGuard(std::sync::Arc<dyn crate::traits::HostProc>);
            impl Drop for ProcGuard {
                fn drop(&mut self) {
                    let _ = self.0.close_input();
                    self.0.kill();
                }
            }
            let guard = ProcGuard(p.clone());
            for l in lines {
                let mut buf = l.as_bytes().to_vec();
                buf.push(b'\n');
                p.write(&buf)?;
            }
            let done_rx = p.done();
            let res = crossbeam_channel::select! {
                recv(rx) -> b => b.map_err(|_| anyhow!("{} exited without answering", argv[0])),
                recv(done_rx) -> _ => {
                    if let Ok(b) = rx.try_recv() {
                        Ok(b)
                    } else {
                        Err(anyhow!("{} exited without answering", argv[0]))
                    }
                }
                recv(crossbeam_channel::after(timeout)) -> _ => Err(anyhow!("context deadline exceeded")),
            };
            drop(guard);
            return res;
        }
        if !on.is_empty() {
            bail!("host {on} is not available");
        }
        // Local fallback when no local HostApi is installed.
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        if !dir.is_empty() {
            cmd.current_dir(dir);
        }
        for kv in env {
            if let Some((k, v)) = kv.split_once('=') {
                cmd.env(k, v);
            }
        }
        let mut child = self.start_process(&mut cmd, false)?;
        let pid = child.id();
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
        let mut stdin = child.stdin.take();
        let (tx, rx) = crossbeam_channel::bounded::<Vec<u8>>(1);
        let (done_tx, done_rx) = crossbeam_channel::bounded::<()>(1);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        while buf.ends_with(b"\n") || buf.ends_with(b"\r") {
                            buf.pop();
                        }
                        if pick(&buf) {
                            let _ = tx.try_send(buf.clone());
                            break;
                        }
                    }
                }
            }
            let _ = done_tx.send(());
        });
        let write_err = (|| -> Result<()> {
            if let Some(ref mut w) = stdin {
                for l in lines {
                    w.write_all(l.as_bytes())?;
                    w.write_all(b"\n")?;
                }
                w.flush()?;
            }
            Ok(())
        })();
        let res = if let Err(e) = write_err {
            Err(e)
        } else {
            crossbeam_channel::select! {
                recv(rx) -> b => b.map_err(|_| anyhow!("{} exited without answering", argv[0])),
                recv(done_rx) -> _ => {
                    if let Ok(b) = rx.try_recv() {
                        Ok(b)
                    } else {
                        Err(anyhow!("{} exited without answering", argv[0]))
                    }
                }
                recv(crossbeam_channel::after(timeout)) -> _ => Err(anyhow!("context deadline exceeded")),
            }
        };
        drop(stdin);
        let _ = child.kill();
        let _ = child.wait();
        self.reaped(pid);
        res
    }

    /// Go `Hub.commands`: cached slash commands for a claude session.
    /// Calls `Hub::claude_initialize` (defined in `models.rs`).
    pub fn commands(&self, on: &str, account: &str, provider: &str, dir: &str) -> Vec<SlashCmd> {
        if !provider.is_empty() && provider != "claude" {
            return Vec::new();
        }
        let set = self.settings();
        let env = account_env(set.accounts_on(on), account, |v| remote_home(self, on, v));
        let key = format!("{on}\x00{}\x00{dir}", env.join("\x00"));
        if let Some(cached) = self.mu.lock().cmds.get(&key) {
            return cached.clone();
        }
        let Ok(info) = self.claude_initialize(on, &env, dir) else {
            return Vec::new();
        };
        let cmds = info.commands;
        self.mu.lock().cmds.insert(key, cmds.clone());
        cmds
    }
}

/// The command being typed: the text after a leading '/' up to the caret, if
/// there is no whitespace before the caret. `caret` counts chars.
pub fn slash_token(value: &str, caret: i64) -> Option<String> {
    let r: Vec<char> = value.chars().collect();
    let caret = if caret < 0 || caret as usize > r.len() { r.len() } else { caret as usize };
    if caret == 0 || r[0] != '/' {
        return None;
    }
    if r[..caret].iter().any(|c| c.is_whitespace()) {
        return None;
    }
    Some(r[1..caret].iter().collect())
}

pub fn rank_commands(cmds: &[SlashCmd], q: &str) -> Vec<SlashCmd> {
    let q = q.to_lowercase();
    let mut hits: Vec<(&SlashCmd, i32)> = Vec::new();
    for c in cmds {
        if c.name.starts_with('_') || c.description.starts_with("(removed)") || c.description.ends_with("sessions only)") {
            continue;
        }
        let name = c.name.to_lowercase();
        let short = name.split_once(':').map(|(_, s)| s).unwrap_or("");
        let score = if q.is_empty() || name.starts_with(&q) {
            0
        } else if !short.is_empty() && short.starts_with(&q) {
            1
        } else if name.contains(&q) {
            2
        } else {
            continue;
        };
        hits.push((c, score));
    }
    hits.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| cmd_group(a.0).cmp(&cmd_group(b.0)))
            .then_with(|| a.0.name.cmp(&b.0.name))
    });
    hits.into_iter().take(8).map(|(c, _)| c.clone()).collect()
}

fn cmd_group(c: &SlashCmd) -> i32 {
    if c.description.ends_with("(user)") || c.description.ends_with("(project)") {
        0
    } else if c.name.contains(':') {
        1
    } else {
        2
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::{HostApi, HostCmd, HostProc, HostResult, HostState, HostsHub};
    use std::any::Any;
    use std::collections::{BTreeMap, HashMap};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn cmd(name: &str, desc: &str) -> SlashCmd {
        SlashCmd { name: name.into(), description: desc.into(), hint: String::new() }
    }

    #[test]
    fn slash_token_stops_at_space() {
        assert_eq!(slash_token("/rev", -1).as_deref(), Some("rev"));
        assert_eq!(slash_token("/review now", 4).as_deref(), Some("rev"));
        assert_eq!(slash_token("/review now", 9), None);
        assert_eq!(slash_token("hi", 2), None);
        assert_eq!(slash_token("", 0), None);
        assert_eq!(slash_token("/é", 99).as_deref(), Some("é"));
    }

    #[test]
    fn rank_commands_prefers_prefix_then_group() {
        let cmds = vec![
            cmd("review", "Review"),
            cmd("plugin:review", "plugin"),
            cmd("myreview", "mine (user)"),
            cmd("_hidden", ""),
            cmd("old", "(removed) old"),
            cmd("re", "(project)"),
        ];
        let got: Vec<_> = rank_commands(&cmds, "re").into_iter().map(|c| c.name).collect();
        assert_eq!(got, ["re", "review", "plugin:review", "myreview"]);
        assert_eq!(rank_commands(&cmds, "").len(), 4);
    }

    #[test]
    fn init_reply_is_recognised() {
        let line = br#"{"type":"control_response","response":{"request_id":"commands","response":{"commands":[{"name":"x","description":"d","argumentHint":"h"}]}}}"#;
        let got = is_claude_init_reply(line).unwrap();
        assert_eq!(got.commands, vec![SlashCmd { name: "x".into(), description: "d".into(), hint: "h".into() }]);
        assert!(is_claude_init_reply(br#"{"type":"assistant"}"#).is_none());
    }

    struct MockProc {
        done_tx: parking_lot::Mutex<Option<crossbeam_channel::Sender<()>>>,
        done_rx: crossbeam_channel::Receiver<()>,
        on_line: Box<dyn Fn(&[u8]) + Send + Sync>,
    }
    impl HostProc for MockProc {
        fn write(&self, _line: &[u8]) -> sb_hosts::HostResult<()> {
            (self.on_line)(br#"{"type":"control_response","response":{"request_id":"commands","response":{"commands":[{"name":"review","description":"Review","argumentHint":""}]}}}"#);
            self.done_tx.lock().take();
            Ok(())
        }
        fn close_input(&self) -> sb_hosts::HostResult<()> { Ok(()) }
        fn done(&self) -> crossbeam_channel::Receiver<()> { self.done_rx.clone() }
        fn err(&self) -> Option<sb_hosts::HostError> { None }
        fn stderr(&self) -> String { String::new() }
        fn kill(&self) { self.done_tx.lock().take(); }
        fn pid(&self) -> i32 { 1 }
        fn lost(&self) -> bool { false }
    }

    struct MockHost {
        starts: Arc<AtomicUsize>,
    }
    impl HostApi for MockHost {
        fn name(&self) -> &str { "" }
        fn is_local(&self) -> bool { true }
        fn state(&self) -> HostState { HostState::Connected }
        fn info(&self, _ctx: &sb_hosts::Ctx) -> sb_hosts::HostResult<sb_hosts::Info> { Ok(Default::default()) }
        fn run(&self, _ctx: &sb_hosts::Ctx, _c: HostCmd) -> sb_hosts::HostResult<HostResult> { Ok(HostResult::default()) }
        fn start(&self, _s: HostSpec, on_line: Box<dyn Fn(&[u8]) + Send + Sync>) -> sb_hosts::HostResult<Arc<dyn HostProc>> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = crossbeam_channel::bounded(0);
            Ok(Arc::new(MockProc { done_tx: parking_lot::Mutex::new(Some(tx)), done_rx: rx, on_line }))
        }
        fn read_file(&self, _ctx: &sb_hosts::Ctx, _path: &str, _max: i64) -> sb_hosts::HostResult<Vec<u8>> { Err(sb_hosts::HostError::Offline) }
        fn write_file(&self, _ctx: &sb_hosts::Ctx, _path: &str, _data: &[u8], _mode: u32) -> sb_hosts::HostResult<()> { Err(sb_hosts::HostError::Offline) }
        fn stat(&self, _ctx: &sb_hosts::Ctx, _path: &str) -> sb_hosts::HostResult<sb_hosts::FileInfo> { Err(sb_hosts::HostError::Offline) }
        fn remove(&self, _ctx: &sb_hosts::Ctx, _path: &str) -> sb_hosts::HostResult<()> { Err(sb_hosts::HostError::Offline) }
        fn remove_all(&self, _ctx: &sb_hosts::Ctx, _path: &str) -> sb_hosts::HostResult<()> { Err(sb_hosts::HostError::Offline) }
        fn mkdir_all(&self, _ctx: &sb_hosts::Ctx, _path: &str, _mode: u32) -> sb_hosts::HostResult<()> { Err(sb_hosts::HostError::Offline) }
        fn real_path(&self, _ctx: &sb_hosts::Ctx, path: &str) -> sb_hosts::HostResult<String> { Ok(path.into()) }
        fn copy_file(&self, _ctx: &sb_hosts::Ctx, _src: &str, _dst: &str) -> sb_hosts::HostResult<()> { Err(sb_hosts::HostError::Offline) }
        fn temp_file(&self, _ctx: &sb_hosts::Ctx, _prefix: &str) -> sb_hosts::HostResult<String> { Err(sb_hosts::HostError::Offline) }
        fn read_at(&self, _ctx: &sb_hosts::Ctx, _path: &str, _off: i64, _n: usize) -> sb_hosts::HostResult<Vec<u8>> { Err(sb_hosts::HostError::Offline) }
        fn append(&self, _ctx: &sb_hosts::Ctx, _path: &str, _data: &[u8]) -> sb_hosts::HostResult<()> { Err(sb_hosts::HostError::Offline) }
        fn load(&self, _ctx: &sb_hosts::Ctx) -> sb_hosts::HostResult<sb_hosts::Load> { Err(sb_hosts::HostError::Offline) }
        fn usage(&self, _ctx: &sb_hosts::Ctx, _pids: &[i32]) -> sb_hosts::HostResult<HashMap<i32, sb_hosts::Usage>> { Err(sb_hosts::HostError::Offline) }
        fn relay(&self, _ctx: &sb_hosts::Ctx, _port: u16) -> sb_hosts::HostResult<u16> { Err(sb_hosts::HostError::Offline) }
    }
    struct MockHostsHub(Arc<MockHost>);
    impl HostsHub for MockHostsHub {
        fn host_for(&self, _name: &str) -> Option<Arc<dyn HostApi>> { Some(self.0.clone()) }
        fn as_any(&self) -> &dyn Any { self }
    }

    #[test]
    fn commands_initializes_once_and_caches_per_key() {
        let starts = Arc::new(AtomicUsize::new(0));
        let h = Hub::new(BTreeMap::new(), "");
        h.install_hosts(Arc::new(MockHostsHub(Arc::new(MockHost { starts: starts.clone() }))));

        assert!(h.commands("vm", "", "codex", "/tmp").is_empty());
        assert_eq!(starts.load(Ordering::SeqCst), 0);

        let first = h.commands("vm", "", "claude", "/tmp");
        assert_eq!(first, vec![cmd("review", "Review")]);
        let second = h.commands("vm", "", "", "/tmp");
        assert_eq!(second, first);
        assert_eq!(starts.load(Ordering::SeqCst), 1, "commands should cache across calls");

        let line = h
            .one_shot("vm", &[], &["claude".into()], "/tmp", &[claude_init_request()], Duration::from_secs(5), |b| {
                is_claude_init_reply(b).is_some()
            })
            .unwrap();
        assert_eq!(is_claude_init_reply(&line).unwrap().commands, first);
    }
}
