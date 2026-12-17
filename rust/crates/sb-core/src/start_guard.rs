//! Port of start_guard.go: what the dispatcher may start without asking the user.
//! Go's `context.Context` (cancellation plus the script values `scriptWhy` and
//! `startParent`) becomes `StartCtx`.

use crate::signal::Signal;
use crate::{Agent, Hub, HostFolder, Operator, Pending, State, CLOUD_HOST};
use serde_json::{Map, Value};
use std::path::Path;
use std::sync::Arc;

/// Rank of a permission mode; unknown modes rank like "plan" (0), as Go's map lookup does.
pub fn mode_rank(mode: &str) -> i32 {
    match mode {
        "plan" => 0,
        "default" => 1,
        "acceptEdits" => 2,
        "auto" => 3,
        "bypassPermissions" => 4,
        _ => 0,
    }
}

pub const DISPATCHER_MODES: [&str; 4] = ["default", "acceptEdits", "auto", "plan"];

pub fn check_dispatcher_mode(mode: &str) -> Result<(), String> {
    if mode == "bypassPermissions" {
        return Err("the dispatcher cannot start a session with bypassPermissions; ask the user to start it themselves".into());
    }
    if !mode.is_empty() && !DISPATCHER_MODES.contains(&mode) {
        return Err(format!(
            "unknown permission_mode {}; use default, acceptEdits, auto or plan, or leave it out for the user's default",
            crate::style::go_quote(mode)
        ));
    }
    Ok(())
}


/// What Go carries in the start call's context.
#[derive(Clone, Default)]
pub struct StartCtx {
    /// Go `startParent(ctx)`: "" means "dispatcher"; scripts set "script:<name>".
    pub parent: String,
    /// Go `scriptWhy(ctx)`: a script's reason the user must approve, if any.
    pub script_why: String,
    /// Closed when the caller gives up (Go `ctx.Done()`).
    pub cancel: Option<Arc<Signal>>,
}

impl StartCtx {
    pub fn start_parent(&self) -> &str {
        if self.parent.is_empty() {
            "dispatcher"
        } else {
            &self.parent
        }
    }
}

/// Go `within(dir, p)` (mcp.go): p is dir or inside it, after resolving symlinks.
pub fn within(dir: &str, p: &str) -> bool {
    within_on("", dir, p)
}

/// Go `withinOn` (mcp.go) with `relOn` (hostpath.go). Remote paths compare cleaned.
pub fn within_on(on: &str, dir: &str, p: &str) -> bool {
    if p.is_empty() || dir.is_empty() {
        return false;
    }
    if !on.is_empty() {
        let (d, q) = (crate::place::clean_path(dir), crate::place::clean_path(p));
        return q == d || d == "/" || q.starts_with(&format!("{d}/"));
    }
    let (d, q) = (sb_repo::real_path(Path::new(dir)), sb_repo::real_path(Path::new(p)));
    q.starts_with(&d)
}

impl Hub {
    /// Remembers a folder (its repo root when it is in one) the user approved.
    pub fn remember_folder(&self, on: &str, dir: &str) {
        let root = self.repo_root(on, dir);
        let f = HostFolder { host: on.to_string(), dir: if root.is_empty() { dir.to_string() } else { root } };
        self.update_settings(|s| {
            if !s.approved_folders.contains(&f) {
                s.approved_folders.push(f);
            }
        });
    }

    /// Whether dir is inside a folder the user already works in on that host.
    pub fn known_folder(&self, on: &str, dir: &str) -> bool {
        let set = self.settings();
        let mut roots: Vec<String> = Vec::new();
        if on.is_empty() {
            roots.push(set.last_cwd.clone());
        } else if let Some(c) = set.host(on) {
            for r in &c.repos {
                if !r.remote.is_empty() {
                    roots.push(crate::place::remote_home(self, on, &r.remote));
                }
            }
            roots.extend(c.recent.iter().cloned());
        }
        for f in &set.approved_folders {
            if f.host == on {
                roots.push(f.dir.clone());
            }
        }
        for a in self.agents().into_iter().chain(self.archived()) {
            let m = a.meta();
            if m.host == on {
                roots.extend([m.cwd, m.repo, m.worktree]);
            }
        }
        if !on.is_empty() {
            let Some(real) = crate::place::host_real(self, on, dir) else { return false };
            return roots.iter().any(|r| !r.is_empty() && crate::place::host_real(self, on, r).is_some_and(|rr| within_on(on, &rr, &real)));
        }
        roots.iter().any(|r| !r.is_empty() && within(r, dir))
    }

    /// Why starting this session needs the user's approval (empty: it does not).
    /// `granted` is the operator's mode (Go `op.mode()`), "" without an operator.
    pub fn start_reasons(&self, on: &str, dir: &str, mode: &str, granted: &str) -> Vec<String> {
        let mut why = Vec::new();
        let set = self.settings();
        let def = if set.mode.is_empty() { "default".to_string() } else { set.mode.clone() };
        let (mut allowed, mut what) = (def.clone(), format!("your default mode, {def}"));
        if mode_rank(granted) > mode_rank(&def) {
            allowed = granted.to_string();
            what = format!("the operator's agency, {granted}");
        }
        if mode_rank(mode) > mode_rank(&allowed) || mode == "bypassPermissions" {
            why.push(format!("{mode} is above {what}"));
        }
        if !on.is_empty() && on != CLOUD_HOST && !set.host(on).is_some_and(|c| c.placeable) {
            why.push(format!("{on} is not marked as a host the dispatcher may place sessions on"));
        }
        if !self.known_folder(on, dir) {
            if !on.is_empty() {
                why.push(format!("{dir} on {on} is outside the repos of sessions on that host, on the wall or archived"));
            } else {
                why.push(format!("{dir} is outside the repos of sessions on the wall or archived"));
            }
        }
        why
    }

    /// Asks the user on the dispatcher before starting a session that needs it.
    #[allow(clippy::too_many_arguments)]
    pub fn approve_start(&self, ctx: &StartCtx, provider: &str, on: &str, dir: &str, mode: &str, op: &Operator, granted: &str) -> Result<(), String> {
        let mut why = self.start_reasons(on, dir, mode, granted);
        if !ctx.script_why.is_empty() {
            why.push(ctx.script_why.clone());
        }
        if why.is_empty() {
            return Ok(());
        }
        let where_ = if on.is_empty() { dir.to_string() } else { format!("{dir} on {on}") };
        let mut who = crate::agent::provider_name(provider).to_string();
        if !op.id.is_empty() {
            who = format!("{who} as {}", op.name);
        }
        let mut summary = format!("{who} in {where_}, mode {mode}: {}", why.join("; "));
        let p = ctx.start_parent();
        if p != "dispatcher" {
            summary = format!("your script {} wants {summary}", p.strip_prefix("script:").unwrap_or(p));
        }
        let mut input = Map::new();
        input.insert("agent".into(), crate::agent::provider_name(provider).into());
        input.insert("folder".into(), dir.into());
        input.insert("permission_mode".into(), mode.into());
        if !on.is_empty() {
            input.insert("host".into(), on.into());
        }
        if !op.id.is_empty() {
            input.insert("operator".into(), op.name.clone().into());
        }
        let allowed = self.dispatcher.ask_user(ctx.cancel.as_deref(), "start_session", &summary, input)?;
        if !allowed {
            return Err(format!("the user declined starting a session ({summary}); do not try again unless the user asks"));
        }
        if why.len() == 1 && !self.known_folder(on, dir) {
            self.remember_folder(on, dir);
        }
        Ok(())
    }
}

impl Agent {
    /// Puts a yes/no prompt on this agent and waits for the user, or for `cancel`.
    pub fn ask_user(self: &Arc<Self>, cancel: Option<&Signal>, tool: &str, summary: &str, input: Map<String, Value>) -> Result<bool, String> {
        let (tx, rx) = crossbeam_channel::bounded::<bool>(1);
        let p = Arc::new(Pending {
            req_id: crate::agent::new_id(),
            tool: tool.into(),
            summary: summary.into(),
            input,
            decide: Some(Box::new(move |ok| {
                let _ = tx.try_send(ok);
            })),
            ..Default::default()
        });
        let p2 = p.clone();
        self.event(move |i| {
            i.pending.push(p2);
            true
        });
        let never = crossbeam_channel::never();
        let cancel_rx = cancel.map(|c| c.rx()).unwrap_or(never);
        crossbeam_channel::select! {
            recv(rx) -> ok => Ok(ok.unwrap_or(false)),
            recv(cancel_rx) -> _ => {
                {
                    let mut i = self.mu.lock();
                    if let Some(k) = i.pending.iter().position(|x| Arc::ptr_eq(x, &p)) {
                        i.pending.remove(k);
                    }
                    if i.pending.is_empty() && i.state == State::NeedsYou {
                        i.state = State::Working;
                        i.activity = "Thinking".into();
                    }
                }
                self.changed();
                Err("the start was canceled before the user answered".into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatcher_modes_refuse_bypass_and_unknown() {
        for (mode, want) in [
            ("bypassPermissions", "bypassPermissions"),
            ("yolo", "default, acceptEdits, auto or plan"),
            ("dontAsk", "default, acceptEdits, auto or plan"),
        ] {
            let err = check_dispatcher_mode(mode).unwrap_err();
            assert!(err.contains(want), "{mode}: {err}");
        }
        for mode in ["", "default", "acceptEdits", "auto", "plan"] {
            assert!(check_dispatcher_mode(mode).is_ok(), "{mode}");
        }
        assert!(mode_rank("auto") > mode_rank("acceptEdits"));
    }

    #[test]
    fn known_folder() {
        let (repo, approved, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let s = |d: &tempfile::TempDir| d.path().to_string_lossy().to_string();
        let h = Hub::new(Default::default(), "");
        let arch = Agent::new(Arc::downgrade(&h), crate::Meta { repo: s(&repo), ..Default::default() });
        h.mu.lock().archived.push(arch);
        assert!(h.known_folder("", &format!("{}/sub", s(&repo))), "a folder in an archived session's repo is not known");
        h.remember_folder("", &s(&approved));
        assert!(h.known_folder("", &s(&approved)), "a remembered folder is not known");
        assert!(!h.known_folder("vm", &s(&approved)), "a folder remembered locally is known on another host");
        assert!(!h.known_folder("", &s(&other)), "an unrelated folder is known");
    }

    #[test]
    fn start_reasons_follow_the_default_mode() {
        let h = Hub::new(Default::default(), "");
        let known = tempfile::tempdir().unwrap();
        let k = known.path().to_string_lossy().to_string();
        h.mu.lock().settings.last_cwd = k.clone();
        for mode in ["", "default", "plan"] {
            assert!(h.start_reasons("", &k, mode, "").is_empty(), "{mode}");
        }
        assert_eq!(h.start_reasons("", &k, "acceptEdits", ""), ["acceptEdits is above your default mode, default"]);
        assert!(h.start_reasons("", &k, "acceptEdits", "auto").is_empty());
        h.mu.lock().settings.mode = "bypassPermissions".into();
        assert_eq!(h.start_reasons("", &k, "bypassPermissions", ""), ["bypassPermissions is above your default mode, bypassPermissions"]);
        let other = tempfile::tempdir().unwrap();
        let o = other.path().to_string_lossy().to_string();
        assert!(h.start_reasons("", &o, "default", "")[0].contains("outside"));
    }

    #[test]
    fn a_cancelled_ask_takes_its_prompt_back() {
        let h = Hub::new(Default::default(), "");
        let d = h.dispatcher.clone();
        let cancel = Arc::new(Signal::new());
        let c2 = cancel.clone();
        let t = std::thread::spawn(move || d.ask_user(Some(&c2), "start_session", "x", Map::new()));
        while h.dispatcher.snapshot().pending.is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        cancel.close();
        assert!(t.join().unwrap().is_err());
        assert!(h.dispatcher.snapshot().pending.is_empty());
    }

    #[test]
    fn an_answered_ask_returns_the_answer() {
        let h = Hub::new(Default::default(), "");
        let d = h.dispatcher.clone();
        let t = std::thread::spawn(move || d.ask_user(None, "start_session", "x", Map::new()));
        let p = loop {
            if let Some(p) = h.dispatcher.snapshot().pending.first().cloned() {
                break p;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        (p.decide.as_ref().unwrap())(true);
        assert_eq!(t.join().unwrap(), Ok(true));
    }

    fn wait_dispatcher_ask(h: &Hub) -> Arc<Pending> {
        for _ in 0..400 {
            let s = h.dispatcher.snapshot();
            if s.state == State::NeedsYou {
                if let Some(p) = s.pending.into_iter().find(|p| p.tool == "start_session") {
                    return p;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("timed out waiting for dispatcher start_session prompt");
    }

    fn answer_prompt(h: &Arc<Hub>, p: &Arc<Pending>, allow: bool) {
        {
            let mut i = h.dispatcher.mu.lock();
            if let Some(pos) = i.pending.iter().position(|x| Arc::ptr_eq(x, p)) {
                i.pending.remove(pos);
            }
            if i.pending.is_empty() && i.state == State::NeedsYou {
                i.state = State::Working;
                i.activity = "Thinking".into();
            }
        }
        (p.decide.as_ref().unwrap())(allow);
    }

    #[test]
    fn start_session_above_the_users_default_waits_for_the_user() {
        let h = Hub::new(Default::default(), "");
        let known = tempfile::tempdir().unwrap();
        let k = known.path().to_string_lossy().into_owned();
        h.mu.lock().settings.last_cwd = k.clone();

        let h2 = h.clone();
        let k2 = k.clone();
        let t = std::thread::spawn(move || h2.approve_start(&StartCtx::default(), "claude", "", &k2, "acceptEdits", &Operator::default(), ""));
        let p = wait_dispatcher_ask(&h);
        assert!(p.summary.contains("acceptEdits") && p.summary.contains(&k), "prompt: {}", p.summary);
        answer_prompt(&h, &p, true);
        assert!(t.join().unwrap().is_ok());
        assert!(h.dispatcher.snapshot().pending.is_empty());
    }

    #[test]
    fn start_session_auto_is_above_accept_edits() {
        let h = Hub::new(Default::default(), "");
        let known = tempfile::tempdir().unwrap();
        let k = known.path().to_string_lossy().into_owned();
        {
            let mut i = h.mu.lock();
            i.settings.last_cwd = k.clone();
            i.settings.mode = "acceptEdits".into();
        }
        assert!(h.approve_start(&StartCtx::default(), "claude", "", &k, "acceptEdits", &Operator::default(), "").is_ok());

        let h2 = h.clone();
        let k2 = k.clone();
        let t = std::thread::spawn(move || h2.approve_start(&StartCtx::default(), "claude", "", &k2, "auto", &Operator::default(), ""));
        let p = wait_dispatcher_ask(&h);
        answer_prompt(&h, &p, false);
        let err = t.join().unwrap().unwrap_err();
        assert!(err.contains("declined"), "{err}");
    }

    #[test]
    fn start_session_outside_known_repos_waits_for_the_user_and_remembers_when_approved() {
        let h = Hub::new(Default::default(), "");
        let vogon = tempfile::tempdir().unwrap();
        let v = vogon.path().to_string_lossy().into_owned();

        // Declining does not remember the folder.
        let (h2, v2) = (h.clone(), v.clone());
        let t = std::thread::spawn(move || h2.approve_start(&StartCtx::default(), "claude", "", &v2, "default", &Operator::default(), ""));
        let p = wait_dispatcher_ask(&h);
        assert!(p.summary.contains(&v) && p.summary.contains("outside"), "prompt: {}", p.summary);
        answer_prompt(&h, &p, false);
        assert!(t.join().unwrap().is_err());
        assert!(!h.known_folder("", &v));

        // Approving when folder is the only reason remembers it.
        let (h2, v2) = (h.clone(), v.clone());
        let t = std::thread::spawn(move || h2.approve_start(&StartCtx::default(), "claude", "", &v2, "default", &Operator::default(), ""));
        let p = wait_dispatcher_ask(&h);
        answer_prompt(&h, &p, true);
        assert!(t.join().unwrap().is_ok());
        assert!(h.known_folder("", &v), "approved folder was not remembered");
    }

    #[test]
    fn a_folder_under_a_session_on_the_wall_is_known() {
        let h = Hub::new(Default::default(), "");
        let repo = tempfile::tempdir().unwrap();
        let r = repo.path().to_string_lossy().into_owned();
        let trillian = Agent::new(Arc::downgrade(&h), crate::Meta { title: "Trillian".into(), cwd: r.clone(), mode: "default".into(), ..Default::default() });
        h.mu.lock().agents.push(trillian);
        let sub = repo.path().join("heart-of-gold");
        std::fs::create_dir(&sub).unwrap();
        let sub_s = sub.to_string_lossy().into_owned();
        assert!(h.approve_start(&StartCtx::default(), "claude", "", &sub_s, "default", &Operator::default(), "").is_ok());
    }

    #[test]
    fn a_user_default_of_bypass_still_asks() {
        let h = Hub::new(Default::default(), "");
        let known = tempfile::tempdir().unwrap();
        let k = known.path().to_string_lossy().into_owned();
        {
            let mut i = h.mu.lock();
            i.settings.last_cwd = k.clone();
            i.settings.mode = "bypassPermissions".into();
        }
        let (h2, k2) = (h.clone(), k.clone());
        let t = std::thread::spawn(move || h2.approve_start(&StartCtx::default(), "claude", "", &k2, "bypassPermissions", &Operator::default(), ""));
        let p = wait_dispatcher_ask(&h);
        assert!(p.summary.contains("bypassPermissions"), "prompt: {}", p.summary);
        answer_prompt(&h, &p, true);
        assert!(t.join().unwrap().is_ok());
    }

    #[test]
    fn a_cancelled_start_takes_its_prompt_back() {
        let h = Hub::new(Default::default(), "");
        let cancel = Arc::new(Signal::new());
        let ctx = StartCtx { cancel: Some(cancel.clone()), ..Default::default() };
        let other = tempfile::tempdir().unwrap();
        let o = other.path().to_string_lossy().into_owned();
        let h2 = h.clone();
        let t = std::thread::spawn(move || h2.approve_start(&ctx, "claude", "", &o, "default", &Operator::default(), ""));
        wait_dispatcher_ask(&h);
        cancel.close();
        assert!(t.join().unwrap().is_err());
        let s = h.dispatcher.snapshot();
        assert!(s.pending.is_empty() && s.state != State::NeedsYou);
    }

    #[test]
    fn known_folder_works_on_remote_host() {
        use crate::traits::{HostApi, HostCmd, HostProc, HostResult, HostSpec, HostsHub};
        use crate::types::{HostConfig, RepoMap};
        use sb_hosts::{Ctx, FileInfo, HostError, Info, Load, Usage};
        use std::any::Any;
        use std::collections::HashMap;

        struct EchoHost;
        impl HostApi for EchoHost {
            fn name(&self) -> &str { "vm" }
            fn is_local(&self) -> bool { false }
            fn state(&self) -> crate::traits::HostState { crate::traits::HostState::Connected }
            fn info(&self, _ctx: &Ctx) -> sb_hosts::HostResult<Info> {
                Ok(Info { home: "/home/zaphod".into(), ..Default::default() })
            }
            fn run(&self, _ctx: &Ctx, _c: HostCmd) -> sb_hosts::HostResult<HostResult> { Err(HostError::Offline) }
            fn start(&self, _s: HostSpec, _on_line: Box<dyn Fn(&[u8]) + Send + Sync>) -> sb_hosts::HostResult<Arc<dyn HostProc>> {
                Err(HostError::Other("unused".into()))
            }
            fn read_file(&self, _ctx: &Ctx, _path: &str, _max: i64) -> sb_hosts::HostResult<Vec<u8>> { Err(HostError::Offline) }
            fn write_file(&self, _ctx: &Ctx, _path: &str, _data: &[u8], _mode: u32) -> sb_hosts::HostResult<()> { Err(HostError::Offline) }
            fn stat(&self, _ctx: &Ctx, _path: &str) -> sb_hosts::HostResult<FileInfo> { Err(HostError::Offline) }
            fn remove(&self, _ctx: &Ctx, _path: &str) -> sb_hosts::HostResult<()> { Err(HostError::Offline) }
            fn remove_all(&self, _ctx: &Ctx, _path: &str) -> sb_hosts::HostResult<()> { Err(HostError::Offline) }
            fn mkdir_all(&self, _ctx: &Ctx, _path: &str, _mode: u32) -> sb_hosts::HostResult<()> { Err(HostError::Offline) }
            fn real_path(&self, _ctx: &Ctx, path: &str) -> sb_hosts::HostResult<String> { Ok(path.into()) }
            fn copy_file(&self, _ctx: &Ctx, _src: &str, _dst: &str) -> sb_hosts::HostResult<()> { Err(HostError::Offline) }
            fn temp_file(&self, _ctx: &Ctx, _prefix: &str) -> sb_hosts::HostResult<String> { Err(HostError::Offline) }
            fn read_at(&self, _ctx: &Ctx, _path: &str, _off: i64, _n: usize) -> sb_hosts::HostResult<Vec<u8>> { Err(HostError::Offline) }
            fn append(&self, _ctx: &Ctx, _path: &str, _data: &[u8]) -> sb_hosts::HostResult<()> { Err(HostError::Offline) }
            fn load(&self, _ctx: &Ctx) -> sb_hosts::HostResult<Load> { Err(HostError::Offline) }
            fn usage(&self, _ctx: &Ctx, _pids: &[i32]) -> sb_hosts::HostResult<HashMap<i32, Usage>> { Err(HostError::Offline) }
            fn relay(&self, _ctx: &Ctx, _port: u16) -> sb_hosts::HostResult<u16> { Err(HostError::Offline) }
        }
        struct OneHost;
        impl HostsHub for OneHost {
            fn host_for(&self, name: &str) -> Option<Arc<dyn HostApi>> {
                (name == "vm").then(|| Arc::new(EchoHost) as Arc<dyn HostApi>)
            }
            fn as_any(&self) -> &dyn Any { self }
        }

        let h = Hub::new(Default::default(), "");
        h.mu.lock().settings.hosts.push(HostConfig {
            name: "vm".into(),
            repos: vec![RepoMap { local: "/local/app".into(), remote: "~/work/app".into() }],
            ..Default::default()
        });
        h.install_hosts(Arc::new(OneHost));
        assert!(h.known_folder("vm", "/home/zaphod/work/app/sub"));
        assert!(!h.known_folder("vm", "/home/zaphod/other"));
    }
}
