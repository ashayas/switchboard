//! dispatcher_host.go: where the dispatcher runs and what to say when no
//! coding agent can run it, including the Hub-bound placement and probing logic.

use crate::defs::host_label;
use crate::server::RemoteHosts;
use sb_core::agent::new_id;
use sb_core::hub::Hub;
use sb_core::models::{claude_model_names, codex_model_names, static_model_names};
use sb_core::place::remote_home;
use sb_core::providers::{
    agents_here, check_bin, first_installed, goos, install_command, provider_name,
    provider_or_claude, PROVIDERS,
};
use sb_core::traits::HostState;
use sb_core::types::{DispCheck, Entry, EntryKind, Meta, PendingCleanup, State};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub use sb_core::hub::{dispatcher_home, fix_dispatcher_place};

/// Go `foundAgents`: the providers `find` locates, in list order. With none
/// found, the first lookup error, if any.
pub fn found_agents<E>(mut find: impl FnMut(&str) -> Result<String, E>) -> Result<Vec<String>, Option<E>> {
    let mut out = Vec::new();
    let mut why = None;
    for p in PROVIDERS {
        let (path, err) = match find(p) {
            Ok(path) => (path, None),
            Err(e) => (String::new(), Some(e)),
        };
        if why.is_none() {
            why = err;
        }
        if !path.is_empty() {
            out.push(p.to_string());
        }
    }
    if !out.is_empty() {
        return Ok(out);
    }
    match why {
        Some(e) => Err(Some(e)),
        None => Ok(Vec::new()),
    }
}

/// Go `installList`.
pub fn install_list(goos: &str) -> String {
    let cmds: Vec<String> =
        PROVIDERS.iter().map(|p| format!("{} with `{}`", provider_name(p), install_command(p, goos))).collect();
    let (last, rest) = cmds.split_last().expect("providers");
    format!("{} or {}", rest.join(", "), last)
}

/// Go `noAgentText`.
pub fn no_agent_text() -> String {
    format!(
        "No coding agent is installed, so the dispatcher cannot run. Install one in a terminal, then send again: {}. Or pick a host for the dispatcher in Settings > Hosts.",
        install_list(sb_core::providers::goos())
    )
}

/// Go `noAgentOnText`.
pub fn no_agent_on_text(on: &str, goos: &str) -> String {
    format!(
        "No coding agent is installed on {on}, so the dispatcher cannot run. Install one there, then send again: {}.",
        install_list(goos)
    )
}

/// Go `dispatcherWarning`: the line shown over the command bar, or "".
pub fn dispatcher_warning(on: &str, connected: bool, known: bool, agents: &[String], goos: &str, fail: &str) -> String {
    if !fail.is_empty() {
        return fail.into();
    }
    if !agents.is_empty() {
        return String::new();
    }
    if on.is_empty() {
        return no_agent_text();
    }
    if !connected {
        return format!("The dispatcher runs on {on}, which is unreachable. Messages to it wait until it is back.");
    }
    if !known {
        return String::new();
    }
    no_agent_on_text(on, goos)
}

/// Go `Hub.dispatcherHost`.
pub fn dispatcher_host(hub: &Arc<Hub>) -> String {
    hub.dispatcher.mu.lock().meta.host.clone()
}

/// Go `Hub.SetDispatcherModel`.
pub fn set_dispatcher_model(hub: &Arc<Hub>, model: &str) {
    {
        let mut d = hub.dispatcher.mu.lock();
        d.meta.model = model.to_string();
    }
    hub.save();
    hub.dispatcher.changed();
}

/// Go `Hub.dispatcherModelChoices`.
pub fn dispatcher_model_choices(hub: &Arc<Hub>) -> (Vec<String>, usize) {
    let snap = hub.dispatcher.snapshot();
    let model = snap.meta.model.clone();
    let prov = provider_or_claude(&snap.meta.provider);
    let mut names = vec!["Default".to_string()];
    match prov {
        "claude" => {
            let cm = hub.mu.lock().claude_models.clone();
            names.extend(claude_model_names(cm.iter().map(String::as_str)));
        }
        "codex" => names.extend(codex_model_names()),
        other => names.extend(static_model_names(other)),
    }
    let idx = |list: &[String], m: &str| list.iter().position(|x| x == m).unwrap_or(0);
    if !model.is_empty() && idx(&names, &model) == 0 && names[0] != model {
        names.push(model.clone());
    }
    let sel = idx(&names, &model);
    (names, sel)
}

/// Go `Hub.placeDispatcher`.
pub fn place_dispatcher(hub: &Arc<Hub>, remote: Option<Arc<dyn RemoteHosts>>) {
    if hub.demo.load(Ordering::SeqCst) {
        return;
    }
    let set = hub.settings();
    let (on, account) = (set.dispatcher_host, set.dispatcher_account);
    let d = hub.dispatcher.clone();
    let (old, away) = {
        let mut i = d.mu.lock();
        if i.meta.host == on && i.meta.account == account {
            return;
        }
        if i.p.is_some() && (i.busy() || !i.pending.is_empty()) {
            return;
        }
        let old = i.p.take();
        if old.is_some() {
            i.cost_base += i.proc_cost;
            i.proc_cost = 0.0;
        }
        let mut away = PendingCleanup::default();
        if !i.meta.host_proc.is_empty()
            && !i.meta.host.is_empty()
            && hub.hosts().host_state(&i.meta.host) != HostState::Connected
        {
            away = PendingCleanup {
                meta: i.meta.clone(),
                proc: i.meta.host_proc.clone(),
                ..Default::default()
            };
        }
        let moved = i.meta.host != on;
        i.meta.host = on.clone();
        i.meta.account = account;
        i.meta.id = new_id();
        i.meta.thread.clear();
        i.meta.launched = false;
        i.meta.host_proc.clear();
        i.meta.cwd = dispatcher_home(&on);
        if i.state == State::Failed {
            i.state = State::Done;
            i.err.clear();
        }
        if moved {
            i.add_entry(Entry {
                kind: EntryKind::Note,
                text: format!(
                    "The dispatcher now runs on {} and starts a new conversation there.",
                    host_label(&on)
                ),
                ..Default::default()
            });
        }
        (old, away)
    };
    if !away.proc.is_empty() {
        hub.queue_cleanup(away);
    }
    if let Some(p) = old {
        p.stop();
    }
    d.changed();
    let h1 = hub.clone();
    std::thread::spawn(move || h1.save());
    let h2 = hub.clone();
    std::thread::spawn(move || check_dispatcher(&h2, remote.as_deref(), None, None));
}

/// Go `hostOS`.
pub fn host_os(on: &str, remote: Option<&dyn RemoteHosts>) -> String {
    if on.is_empty() {
        return goos().to_string();
    }
    remote.map(|r| r.os(on)).unwrap_or_default()
}

/// Optional probe callbacks for remote host agent discovery and Claude login check.
pub type AgentFinder<'a> = &'a dyn Fn(&str, &str, &str) -> Result<String, String>;
pub type LoginChecker<'a> = &'a dyn Fn(&Meta) -> Result<(), String>;

/// Go `Hub.checkDispatcher`.
pub fn check_dispatcher(
    hub: &Arc<Hub>,
    remote: Option<&dyn RemoteHosts>,
    find_agent: Option<AgentFinder<'_>>,
    check_claude_login: Option<LoginChecker<'_>>,
) {
    let d = hub.dispatcher.clone();
    let (on, account) = {
        let i = d.mu.lock();
        (i.meta.host.clone(), i.meta.account.clone())
    };
    let mut next = DispCheck { on: on.clone(), ..Default::default() };
    if !on.is_empty() && hub.hosts().host_state(&on) == HostState::Connected {
        let agents_res = match find_agent {
            Some(f) => found_agents(|p| f(&on, &account, p)),
            None => Ok(Vec::new()),
        };
        next.goos = host_os(&on, remote);
        match agents_res {
            Ok(agents) => {
                next.agents = agents;
            }
            Err(Some(err)) => {
                next.fail = err;
            }
            Err(None) => {}
        }
        if next.agents.first().map(String::as_str) == Some("claude") {
            if let Some(check) = check_claude_login {
                let m = Meta { host: on.clone(), account, ..Default::default() };
                if let Err(err) = check(&m) {
                    next.fail = err;
                }
            }
        }
    }
    let same = {
        let mut i = hub.mu.lock();
        let same = i.disp == next;
        i.disp = next;
        same
    };
    if !same {
        d.changed();
    }
}

fn hub_bins_map(hub: &Hub) -> HashMap<String, String> {
    hub.bins.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

/// Go `Hub.dispatcherAgents`.
pub fn dispatcher_agents(hub: &Arc<Hub>) -> (String, Vec<String>, String, bool, String) {
    let on = dispatcher_host(hub);
    if on.is_empty() {
        return (String::new(), agents_here(&hub_bins_map(hub)), goos().to_string(), true, String::new());
    }
    let i = hub.mu.lock();
    if i.disp.on != on || i.disp.goos.is_empty() {
        return (on, Vec::new(), String::new(), false, String::new());
    }
    (on, i.disp.agents.clone(), i.disp.goos.clone(), true, i.disp.fail.clone())
}

/// Go `Hub.dispatcherWarning`.
pub fn hub_dispatcher_warning(hub: &Arc<Hub>) -> String {
    let (on, agents, g, known, fail) = dispatcher_agents(hub);
    let connected = on.is_empty() || hub.hosts().host_state(&on) == HostState::Connected;
    dispatcher_warning(&on, connected, known, &agents, &g, &fail)
}

/// Go `Hub.pickDispatcher`.
pub fn pick_dispatcher(
    hub: &Arc<Hub>,
    remote: Option<&dyn RemoteHosts>,
    find_agent: Option<AgentFinder<'_>>,
) -> Result<(), String> {
    if hub.demo.load(Ordering::SeqCst) {
        return Ok(());
    }
    let d = hub.dispatcher.clone();
    let (on, account, mut cwd) = {
        let i = d.mu.lock();
        (i.meta.host.clone(), i.meta.account.clone(), i.meta.cwd.clone())
    };
    if !on.is_empty() && hub.hosts().host_state(&on) != HostState::Connected {
        return Err(format!("The dispatcher runs on {on}, which is unreachable right now."));
    }
    let p: String = if on.is_empty() {
        let bins = hub_bins_map(hub);
        let picked = first_installed(|prov| check_bin(&bins, prov).is_ok());
        if picked.is_empty() {
            return Err(no_agent_text());
        }
        picked.to_string()
    } else {
        let agents = match find_agent {
            Some(f) => found_agents(|prov| f(&on, &account, prov)).map_err(|e| e.unwrap_or_default())?,
            None => Vec::new(),
        };
        if agents.is_empty() {
            return Err(no_agent_on_text(&on, &host_os(&on, remote)));
        }
        agents[0].clone()
    };
    if !on.is_empty() && cwd.starts_with('~') {
        cwd = remote_home(hub, &on, &cwd);
    }
    let mut i = d.mu.lock();
    if i.meta.host != on {
        return Ok(());
    }
    i.meta.cwd = cwd;
    if provider_or_claude(&i.meta.provider) != p && i.p.is_none() {
        i.meta.provider = if p == "claude" { String::new() } else { p.clone() };
        i.meta.id = new_id();
        i.meta.thread.clear();
        i.meta.launched = false;
        i.meta.model.clear();
        i.meta.effort.clear();
        drop(i);
        d.set_driver(hub.driver_for(&p, false));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disp_warn() {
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
    fn disp_warn_names_failure() {
        let login = "Claude is not logged in on heart-of-gold.";
        assert_eq!(dispatcher_warning("heart-of-gold", true, true, &["claude".into()], "darwin", login), login);
        let ssh = "could not reach heart-of-gold to look for Claude: Permission denied";
        let w = dispatcher_warning("heart-of-gold", true, true, &[], "darwin", ssh);
        assert!(w == ssh && !w.contains("Install"), "ssh failed: {w}");
    }

    #[test]
    fn disp_agents_keeps_check_error() {
        let denied = "could not reach heart-of-gold to look for Claude: Permission denied";
        let r = found_agents(|p| if p == "claude" { Err(denied) } else { Ok(String::new()) });
        assert_eq!(r, Err(Some(denied)));
        let r = found_agents(|p| if p == "codex" { Ok("/usr/local/bin/codex".into()) } else { Err(denied) });
        assert_eq!(r, Ok(vec!["codex".to_string()]));
        assert_eq!(found_agents(|_| Ok::<_, &str>(String::new())), Ok(vec![]));
    }

    #[test]
    fn install_list_reads_like_go() {
        assert_eq!(
            install_list("darwin"),
            "Claude with `curl -fsSL https://claude.ai/install.sh | bash`, Codex with `brew install --cask codex` or Gemini with `brew install gemini-cli`"
        );
    }
}
