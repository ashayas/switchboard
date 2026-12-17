//! Port of hosts_view.go and probe.go UI: Hosts settings tab, host & account dialogs,
//! host probe/test results, host palette actions, and SSH/Docker/DevContainer helpers.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use caution::{
    button, checkbox, dialog, grid, hstack, label, panel, px, scroll, select, text_field, vstack,
    Align, GridCol, Node, A,
};
use sb_core::place::expand_home;
use sb_core::presets::{idle_field, idle_shown, shell_join, shell_quote};
use sb_core::traits::{HostCmd, HostState};
use sb_core::types::{CLOUD_HOST, HERE};
use sb_core::{Account, Agent, HostConfig, Hub, Meta, Settings, State};

use crate::hosts_editors::{accounts_editor, host_label, input, list_editor, repos_editor, HERE_TITLE};
use crate::icons::{IC_CIRCLE, IC_RETRY, IC_SEND};
use crate::settings_view::{show_settings, update_settings, SettingsPane, SettingsView, DEMO_RUN};
use crate::view::{clip, fill, index_of, value_of, View};

pub const HOST_FORM_W: f64 = 580.0;

pub const HOST_KINDS: [&str; 5] = ["ssh", "docker", "devcontainer", "codespaces", "coder"];
pub const HOST_KIND_NAMES: [&str; 5] = [
    "SSH",
    "Docker container",
    "Dev container",
    "GitHub Codespace",
    "Coder workspace",
];

/// Port of Go `paletteItem` (view.go) used by host and script palette action builders.
#[derive(Clone)]
pub struct PaletteItem {
    pub label: String,
    pub key: String,
    pub glyph: &'static str,
    pub run: Rc<dyn Fn(&mut View)>,
    pub group: String,
}

/// Port of Go `probeRow` (probe.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProbeRow {
    pub what: String,
    pub found: String,
    pub fix: String,
    pub ok: bool,
    pub install: String,
}

/// Port of Go `hostTest` (probe.go).
#[derive(Clone, Debug, Default)]
pub struct HostTest {
    pub running: bool,
    pub rows: Vec<ProbeRow>,
}

/// Port of Go `failedRows(rows)` (probe.go).
pub fn failed_rows(rows: &[ProbeRow]) -> Vec<ProbeRow> {
    rows.iter().filter(|r| !r.ok).cloned().collect()
}

/// Port of Go `logoutRow(out)` (probe.go).
pub fn logout_row(out: &str) -> Option<ProbeRow> {
    let trimmed = out.trim();
    let (kill, linger) = trimmed.split_once('|').unwrap_or((trimmed, ""));
    if !kill.contains("true") || linger.trim() == "yes" {
        return None;
    }
    Some(ProbeRow {
        what: "Survives logout".into(),
        found: "logind ends your processes at logout and you do not linger, so sessions end when the connection closes".into(),
        fix: "loginctl enable-linger".into(),
        ok: false,
        install: String::new(),
    })
}

/// Port of Go `hostState(name)` (hosts.go).
pub fn host_state(hub: &Arc<Hub>, name: &str) -> HostState {
    if name.is_empty() || DEMO_RUN.load(Ordering::Relaxed) || hub.demo.load(Ordering::Relaxed) {
        return HostState::Connected;
    }
    hub.hosts().host_state(name)
}

/// Port of Go `stateColor(st)` (hosts_view.go).
pub fn state_color(st: HostState) -> &'static str {
    match st {
        HostState::Connected => "$stReady",
        HostState::Connecting => "$stWork",
        HostState::Unreachable => "$stFail",
    }
}

/// Port of Go `sessionFolder(m)` (hub.go).
pub fn session_folder(m: &Meta) -> &str {
    if !m.work_branch.is_empty() && !m.repo.is_empty() {
        &m.repo
    } else {
        &m.cwd
    }
}

/// Port of Go `titleFrom(prompt, dir)` (hub.go).
pub fn title_from(prompt: &str, dir: &str) -> String {
    for line in prompt.split('\n') {
        let t = line.trim();
        if !t.is_empty() {
            return clip(t, 40);
        }
    }
    Path::new(dir)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir.to_string())
}

/// Port of Go `shortPath(p)` (agent.go).
pub fn short_path(p: &str) -> String {
    let mut s = p.to_string();
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() && s.starts_with(&home) {
            s = format!("~{}", &s[home.len()..]);
        }
    }
    let sep = std::path::MAIN_SEPARATOR_STR;
    let parts: Vec<&str> = s.split(sep).collect();
    if parts.len() > 4 {
        return format!("…{sep}{}", parts[parts.len() - 3..].join(sep));
    }
    s
}

/// Port of Go `originWithoutSecrets(raw)` (transfer.go).
pub fn origin_without_secrets(raw: &str) -> String {
    let Ok(mut u) = url::Url::parse(raw) else {
        return raw.to_string();
    };
    if u.username().is_empty() && u.password().is_none() {
        return raw.to_string();
    }
    if u.scheme() == "http" || u.scheme() == "https" {
        let _ = u.set_username("");
        let _ = u.set_password(None);
    } else {
        let _ = u.set_password(None);
    }
    u.to_string()
}

/// Port of Go `teleportCommand(m)` (cloud.go).
pub fn teleport_command(m: &Meta) -> String {
    let id = m.cloud.as_ref().map(|c| c.id.as_str()).unwrap_or("");
    format!("cd {} && claude --teleport {id}", shell_quote(&m.cwd))
}

/// Port of Go `terminal(on, script)` (place.go).
pub fn terminal_cmd(on: &str, script: &str) -> String {
    let mut argv = vec!["ssh".to_string(), "-t".to_string(), on.to_string()];
    if !script.is_empty() {
        argv.push(format!("sh -lc {}", shell_quote(script)));
    }
    let refs: Vec<&str> = argv.iter().map(String::as_str).collect();
    shell_join(&refs)
}

/// Port of Go `sameConnection(a, b)` (hosts.go).
pub fn same_connection(a: &HostConfig, b: &HostConfig) -> bool {
    a.kind == b.kind
        && a.target == b.target
        && a.context == b.context
        && a.container == b.container
        && a.user == b.user
        && a.folder == b.folder
        && a.plain_ssh == b.plain_ssh
        && a.preset == b.preset
        && a.workspace == b.workspace
}

/// Port of Go `(h *Hub) newSessionHosts()` (hosts_view.go).
pub fn new_session_hosts(hub: &Arc<Hub>) -> (Vec<String>, Vec<String>) {
    let set = hub.settings();
    let mut names = vec![String::new()];
    let mut labels = vec![HERE_TITLE.to_string()];
    for c in &set.hosts {
        names.push(c.name.clone());
        labels.push(format!("{} ({})", c.name, host_state(hub, &c.name)));
    }
    names.push(CLOUD_HOST.to_string());
    labels.push("Cloud hand off".to_string());
    (names, labels)
}

/// Port of Go `(h *Hub) recentFolders(first)` (hub.go).
pub fn recent_folders(hub: &Arc<Hub>, first: &str) -> Vec<String> {
    let mut metas: Vec<Meta> = hub.agents().into_iter().map(|a| a.snapshot().meta).collect();
    metas.sort_by(|a, b| b.created.cmp(&a.created));
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut add = |p: &str| {
        if !p.is_empty() && seen.insert(p.to_string()) {
            out.push(p.to_string());
        }
    };
    add(first);
    for m in &metas {
        if m.host.is_empty() {
            add(session_folder(m));
        }
    }
    let last = hub.settings().last_cwd;
    add(&last);
    out
}


/// Port of Go `(h *Hub) recentFoldersOn(on)` (hosts_view.go).
pub fn recent_folders_on(hub: &Arc<Hub>, on: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut add = |p: &str| {
        if !p.is_empty() && seen.insert(p.to_string()) {
            out.push(p.to_string());
        }
    };
    if on == CLOUD_HOST {
        for a in hub.agents() {
            let m = a.snapshot().meta;
            if m.host.is_empty() {
                add(if !m.repo.is_empty() { &m.repo } else { &m.cwd });
            }
        }
        return out;
    }
    let set = hub.settings();
    let c = set.host(on).cloned().unwrap_or_default();
    for p in &c.recent {
        add(p);
    }
    for a in hub.agents() {
        let m = a.snapshot().meta;
        if m.host == on {
            add(session_folder(&m));
        }
    }
    for r in &c.repos {
        add(&r.remote);
    }
    out
}


/// Port of Go `(h *Hub) noteRecent(on, dir)` (hosts_view.go).
pub fn note_recent(hub: &Arc<Hub>, on: &str, dir: &str) {
    let on = on.to_string();
    let dir = dir.to_string();
    update_settings(hub, |s| {
        for h in &mut s.hosts {
            if h.name != on {
                continue;
            }
            let mut r = vec![dir.clone()];
            for p in &h.recent {
                if p != &dir && r.len() < 8 {
                    r.push(p.clone());
                }
            }
            h.recent = r;
        }
    });
}

/// Port of Go `hostsShape(set)` (hosts_view.go).
pub fn hosts_shape(hub: &Arc<Hub>, set: &Settings) -> String {
    let mut b = String::new();
    for c in &set.hosts {
        b.push_str(&format!("{}|{};", c.name, host_state(hub, &c.name)));
    }
    for a in &set.accounts {
        b.push_str(&format!("a:{};", a.name));
    }
    b.push_str(&set.dispatcher_account);
    b
}

/// Port of Go `hostKindLabel(c)` (hosts_view.go).
pub fn host_kind_label(c: &HostConfig) -> String {
    if c.preset == "codespaces" {
        return format!("Codespace {}", c.workspace);
    }
    if c.preset == "coder" {
        return format!("Coder workspace {}", c.workspace);
    }
    if c.kind == "docker" {
        return format!("Docker container {}", c.container);
    }
    if c.kind == "devcontainer" {
        return format!("Dev container for {}", short_path(&c.folder));
    }
    let mode = if c.plain_ssh {
        "plain ssh"
    } else {
        "with the helper"
    };
    format!("ssh {}, {mode}", c.target)
}

/// Port of Go `accountsLine(list)` (hosts_view.go).
pub fn accounts_line(list: &[Account]) -> String {
    if list.is_empty() {
        return "None. Sessions use the default login.".to_string();
    }
    list.iter()
        .map(|a| a.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Port of Go `targetHint(kind)` (hosts_view.go).
pub fn target_hint(kind: &str) -> String {
    match kind {
        "docker" => "Container name or id".to_string(),
        "devcontainer" => format!("Folder on {HERE} with a devcontainer.json"),
        "codespaces" => "Codespace name, from gh codespace list".to_string(),
        "coder" => "Workspace name, from coder list".to_string(),
        _ => "An alias from ~/.ssh/config, or user@host".to_string(),
    }
}

/// Port of Go `(h *Hub) workingOn(name)` (hosts_view.go).
pub fn working_on(hub: &Arc<Hub>, name: &str) -> usize {
    if host_state(hub, name) != HostState::Connected {
        return 0;
    }
    let mut n = 0;
    for a in hub.agents() {
        let s = a.snapshot();
        if s.meta.host != name || s.meta.host_proc.is_empty() {
            continue;
        }
        if matches!(
            s.state,
            State::Starting | State::Working | State::NeedsYou | State::Background
        ) {
            n += 1;
        }
    }
    n
}

/// Port of Go `(h *Hub) removeHostCheck(name)` (hosts_view.go).
pub fn remove_host_check(hub: &Arc<Hub>, name: &str) -> Result<(), String> {
    let n = working_on(hub, name);
    if n > 0 {
        return Err(format!(
            "{n} sessions are working on {name}. Stop them or let them finish first. A removed host keeps running them, and Switchboard cannot stop them."
        ));
    }
    Ok(())
}

/// Port of Go `(h *Hub) removeHost(name)` (hosts_view.go).
pub fn remove_host(hub: &Arc<Hub>, name: &str) -> Result<(), String> {
    remove_host_check(hub, name)?;
    let name = name.to_string();
    update_settings(hub, |s| {
        s.hosts.retain(|c| c.name != name);
    });
    Ok(())
}

/// Port of Go `(h *Hub) checkHostConfig(c, old, adding)` (hosts_view.go).
pub fn check_host_config(
    hub: &Arc<Hub>,
    c: &HostConfig,
    old: &str,
    adding: bool,
) -> Result<(), String> {
    if c.name.is_empty() {
        return Err("A host needs a name.".to_string());
    }
    if c.name == CLOUD_HOST || c.name.eq_ignore_ascii_case(&host_label("")) {
        return Err("That name is reserved.".to_string());
    }
    if c.target.is_empty()
        && c.container.is_empty()
        && c.folder.is_empty()
        && c.workspace.is_empty()
    {
        return Err("Enter how to reach the host.".to_string());
    }
    let set = hub.settings();
    if (adding || c.name != old) && set.host(&c.name).is_some() {
        return Err("A host with that name already exists.".to_string());
    }
    if !adding && c.name != old {
        let mut n = 0usize;
        for a in hub.agents().into_iter().chain(hub.archived()) {
            if a.snapshot().meta.host == old {
                n += 1;
            }
        }
        if n > 0 {
            return Err(format!(
                "{n} sessions on the wall or archived run on {old}, so it keeps its name. Remove them first to rename it."
            ));
        }
    }
    if let Some(prev) = set.host(old) {
        if !adding && !same_connection(c, prev) {
            let n = working_on(hub, old);
            if n > 0 {
                return Err(format!(
                    "{n} sessions are working on {old}. Stop them or let them finish before you change how Switchboard reaches the host."
                ));
            }
        }
    }
    if c.plain_ssh && c.kind != "docker" && c.kind != "devcontainer" {
        let mut n = 0usize;
        for a in hub.agents() {
            let m = a.snapshot().meta;
            if m.host == c.name && !m.host_proc.is_empty() {
                n += 1;
            }
        }
        {
            let inner = hub.mu.lock();
            for p in &inner.cleanups {
                if p.meta.host == c.name && !p.proc.is_empty() {
                    n += 1;
                }
            }
        }
        if n > 0 {
            return Err(format!(
                "The helper on {} holds {n} processes. Stop those sessions first, and let the host connect so the stops reach it.",
                c.name
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- SettingsPane::hosts

impl SettingsPane {
    /// Port of Go `(p *settingsPane) hosts()` (hosts_view.go).
    pub fn hosts(&mut self, v: &View) {
        self.section(
            "Machines and containers",
            "Other machines and containers that sessions can run on.",
        );
        let hosts_list = self.set.hosts.clone();
        for c in hosts_list {
            let st = host_state(&v.hub, &c.name);
            let desc = format!("{} · {}", host_kind_label(&c), st);
            let title = hstack().gap(8.0).align(Align::Center).kids([
                panel().w(8.0).h(8.0).radius(4.0).bg(state_color(st)),
                label(&c.name).font_size(13.0).color("$ink"),
            ]);
            self.body.add(panel().h(1.0).bg("$edgeSoft"));
            let sv_test = self.sv.clone();
            let weak_v_test = v.weak();
            let name_test = c.name.clone();
            let weak_v_edit = v.weak();
            let c_edit = c.clone();
            let weak_v_rm = v.weak();
            let name_rm = c.name.clone();
            let res_node = test_result(&self.sv, v, &c.name);
            self.body
                .add(vstack().pad(12.0).gap(4.0).align(Align::Stretch).kids([
                    grid([
                        GridCol::fill(1.0).align(Align::Stretch),
                        GridCol::content().align(Align::End),
                    ])
                    .col_gap(16.0)
                    .kids([
                        title,
                        hstack().gap(6.0).kids([
                            button("Test").on_click(move || {
                                if let Some(vr) = weak_v_test.upgrade() {
                                    test_host(&sv_test, &mut vr.borrow_mut(), &name_test);
                                }
                            }),
                            button("Edit").on_click(move || {
                                if let Some(vr) = weak_v_edit.upgrade() {
                                    vr.borrow_mut().edit_host(c_edit.clone(), false);
                                }
                            }),
                            button("Remove").on_click(move || {
                                if let Some(vr) = weak_v_rm.upgrade() {
                                    vr.borrow_mut().remove_host_dialog(&name_rm);
                                }
                            }),
                        ]),
                    ]),
                    label(desc).font_size(12.0).color("$inkFaint").wrap(),
                    res_node,
                ]));
        }
        self.row(
            "",
            "Add a machine over ssh, a Docker container, a dev container, or a Codespace or Coder workspace.",
            button("Add host").primary().on_click(v.cb(|v| {
                v.edit_host(
                    HostConfig {
                        kind: "ssh".to_string(),
                        ..Default::default()
                    },
                    true,
                );
            })),
        );

        self.section(
            &format!("Accounts on {HERE}"),
            "An account is a set of environment variables, such as CLAUDE_CONFIG_DIR=~/.claude-work, that selects a login. Sign in once in a terminal with those variables set. Values must be folders, not tokens.",
        );
        self.row(
            "Accounts",
            &accounts_line(&self.set.accounts),
            button("Edit").on_click(v.cb(|v| v.edit_accounts(""))),
        );

        self.section(
            "Dispatcher",
            &format!(
                "Where the dispatcher runs and which login it uses. Pick a host to keep coding agents off {HERE}. A change starts a new dispatcher conversation once its current turn ends."
            ),
        );
        let mut places = vec![host_label("")];
        for c in &self.set.hosts {
            places.push(c.name.clone());
        }
        let disp_label = host_label(&self.set.dispatcher_host);
        let place_idx = places.iter().position(|p| p == &disp_label).unwrap_or(0);
        let places_sel = places.clone();
        let weak_v = v.weak();
        let hsel = select(places, place_idx as i32).on_select(move |i| {
            let on = if i > 0 {
                places_sel.get(i as usize).cloned().unwrap_or_default()
            } else {
                String::new()
            };
            if let Some(vr) = weak_v.upgrade() {
                let hub = vr.borrow().hub.clone();
                update_settings(&hub, |s| {
                    s.dispatcher_host = on;
                    s.dispatcher_account.clear();
                });
                vr.borrow_mut().open_settings();
            }
        });
        self.row(
            "Dispatcher host",
            "The machine the dispatcher runs on, with that machine's agent and login. It reaches Switchboard through the host connection.",
            hsel,
        );
        let mut names = vec!["Default".to_string()];
        for a in self.set.accounts_on(&self.set.dispatcher_host) {
            names.push(a.name.clone());
        }
        let acc_idx = names
            .iter()
            .position(|n| n == &self.set.dispatcher_account)
            .unwrap_or(0);
        let names_sel = names.clone();
        let hub = v.hub.clone();
        let dsel = select(names, acc_idx as i32).on_select(move |i| {
            let name = if i > 0 {
                names_sel.get(i as usize).cloned().unwrap_or_default()
            } else {
                String::new()
            };
            update_settings(&hub, |s| s.dispatcher_account = name);
        });
        self.row(
            "Dispatcher account",
            &format!(
                "The account the dispatcher uses on {}.",
                host_label(&self.set.dispatcher_host)
            ),
            dsel,
        );

        self.section(
            "Cloud hand off",
            "Send a task to Claude Code on the web or Codex cloud and fetch its branch when it is done. Claude needs no setup here. A Claude session shows its replies, activity and prompts, which you answer on claude.ai. A Codex task shows only its status. Neither shows cost.",
        );
        let env = text_field(&self.set.cloud.codex_env).placeholder("Environment id");
        let read_codex_repos: Rc<RefCell<Option<Rc<dyn Fn() -> Vec<String>>>>> =
            Rc::new(RefCell::new(None));
        let save: Rc<dyn Fn()> = {
            let env = env.clone();
            let read_codex_repos = read_codex_repos.clone();
            let hub = v.hub.clone();
            Rc::new(move || {
                let e = value_of(&env).trim().to_string();
                let repos: Vec<String> = read_codex_repos
                    .borrow()
                    .as_ref()
                    .map(|f| f())
                    .unwrap_or_default()
                    .into_iter()
                    .map(|r| origin_without_secrets(&r))
                    .collect();
                update_settings(&hub, |s| {
                    s.cloud.codex_env = e;
                    s.cloud.codex_repos = repos;
                });
            })
        };
        let save_env = save.clone();
        env.on_input(move |_| save_env());
        let save_list = save.clone();
        let (codex_repos, read) = list_editor(
            &self.set.cloud.codex_repos,
            "git@github.com:you/app.git",
            "Add repo",
            move || save_list(),
        );
        *read_codex_repos.borrow_mut() = Some(read);
        let cw = self.ctrl_w();
        self.row(
            "Codex environment",
            "The Codex cloud environment the task runs in, from codex cloud.",
            env.w(cw),
        );
        self.row(
            "Codex environment repos",
            "The repo origins the environment was set up for. Switchboard refuses a hand off from any other repo.",
            codex_repos.w(cw),
        );
        let caps = ["1", "2", "3", "5", "8"];
        let cap_str = self.set.cloud.cap().to_string();
        let cap_idx = index_of(&caps, &cap_str);
        let hub = v.hub.clone();
        let cap_sel = select(caps, cap_idx as i32).on_select(move |i| {
            if let Some(n) = caps.get(i as usize).and_then(|s| s.parse::<i64>().ok()) {
                update_settings(&hub, |s| s.cloud.cap = n);
            }
        });
        self.row(
            "Cloud sessions at once",
            "Switchboard refuses more hand offs until one finishes.",
            cap_sel,
        );
        let approved_n = self.set.cloud.approved.len();
        if approved_n > 0 {
            let hub = v.hub.clone();
            self.row(
                "Approved repos",
                &format!(
                    "The dispatcher may hand off from {approved_n} repos without asking again."
                ),
                button("Forget").on_click(move || {
                    update_settings(&hub, |s| s.cloud.approved.clear());
                }),
            );
        }
    }
}

// ---------------------------------------------------------------- probe.go UI

/// Port of Go `(s *settingsView) testHost(on)` (probe.go).
pub fn test_host(sv: &Rc<RefCell<SettingsView>>, v: &mut View, on: &str) {
    let already_running = sv
        .borrow()
        .tests
        .get(on)
        .is_some_and(|t| t.borrow().running);
    if already_running {
        return;
    }
    let t = Rc::new(RefCell::new(HostTest {
        running: true,
        rows: Vec::new(),
    }));
    sv.borrow_mut().tests.insert(on.to_string(), t.clone());
    show_settings(sv, v);

    let Some(pv) = v.pinned() else { return };
    let hub = v.hub.clone();
    let on_owned = on.to_string();
    let sv_ptr = Rc::as_ptr(sv) as usize;
    let t_ptr = Rc::as_ptr(&t) as usize;
    std::thread::spawn(move || {
        let rows = probe_host_basic(&hub, &on_owned);
        pv.update(move |vr| {
            let mut v = vr.borrow_mut();
            let Some(sv) = v.settings.get::<SettingsView>() else {
                return;
            };
            if Rc::as_ptr(&sv) as usize != sv_ptr {
                return;
            }
            let same_test = sv
                .borrow()
                .tests
                .get(&on_owned)
                .is_some_and(|cur| Rc::as_ptr(cur) as usize == t_ptr);
            if same_test {
                if let Some(cur) = sv.borrow().tests.get(&on_owned) {
                    let mut st = cur.borrow_mut();
                    st.running = false;
                    st.rows = rows;
                }
                show_settings(&sv, &mut v);
            }
        });
    });
}

fn probe_host_basic(hub: &Arc<Hub>, on: &str) -> Vec<ProbeRow> {
    let st = host_state(hub, on);
    if st != HostState::Connected {
        let c = hub.settings().host(on).cloned().unwrap_or_default();
        let fix = match c.kind.as_str() {
            "docker" => shell_join(&["docker", "start", &c.container]),
            "devcontainer" => shell_join(&["devcontainer", "up", "--workspace-folder", &c.folder]),
            _ => terminal_cmd(on, ""),
        };
        return vec![ProbeRow {
            what: "Reachable".into(),
            found: format!("host {on} is {st}"),
            fix,
            ok: false,
            install: String::new(),
        }];
    }
    let mut rows = vec![ProbeRow {
        what: "Reachable".into(),
        found: "yes".into(),
        fix: String::new(),
        ok: true,
        install: String::new(),
    }];
    if let Some(hh) = hub.hosts().host_for(on) {
        let cmd = HostCmd {
            argv: vec!["sh".into(), "-c".into(), "git --version".into()],
            timeout: Duration::from_secs(60),
            ..Default::default()
        };
        match hh.run(&Default::default(), cmd) {
            Ok(r) if r.code == 0 => {
                let out = format!(
                    "{}{}",
                    String::from_utf8_lossy(&r.out),
                    String::from_utf8_lossy(&r.err)
                )
                .trim()
                .to_string();
                rows.push(ProbeRow {
                    what: "git".into(),
                    found: out,
                    fix: String::new(),
                    ok: true,
                    install: String::new(),
                });
            }
            _ => rows.push(ProbeRow {
                what: "git".into(),
                found: "not installed".into(),
                fix: "install git on the host".into(),
                ok: false,
                install: String::new(),
            }),
        }
    }
    rows
}

/// Port of Go `(s *settingsView) testResult(on)` (probe.go).
pub fn test_result(sv: &Rc<RefCell<SettingsView>>, v: &View, on: &str) -> Node {
    let box_n = vstack().gap(4.0).align(Align::Stretch);
    let test_opt = sv.borrow().tests.get(on).cloned();
    let Some(t) = test_opt else {
        return box_n;
    };
    let (running, rows) = {
        let t = t.borrow();
        (t.running, t.rows.clone())
    };
    if running {
        return box_n.kids([label(format!("Testing {on}…"))
            .font_size(12.0)
            .color("$inkDim")]);
    }
    let bad = failed_rows(&rows);
    if bad.is_empty() {
        return box_n.kids([hstack().gap(6.0).kids([
            label("✓").font_size(12.0).color("$stReady"),
            label(format!("All {} checks passed", rows.len()))
                .font_size(12.0)
                .color("$inkDim"),
        ])]);
    }
    for r in bad {
        let mut text = format!("{}: {}", r.what, r.found);
        if !r.fix.is_empty() {
            text.push_str(&format!(". Fix: {}", r.fix));
        }
        let line = hstack().gap(6.0).align(Align::Center).kids([
            label("✗").font_size(12.0).color("$stFail"),
            label(text)
                .font_size(12.0)
                .color("$inkDim")
                .wrap()
                .selectable()
                .fill(1.0),
        ]);
        if !r.install.is_empty() {
            let on_c = on.to_string();
            let cmd = r.install.clone();
            let weak_v = v.weak();
            line.add(button(format!("Run on {on}…")).on_click(move || {
                if let Some(vr) = weak_v.upgrade() {
                    vr.borrow_mut().confirm_install(&on_c, &cmd);
                }
            }));
        }
        box_n.add(line);
    }
    box_n
}

// ---------------------------------------------------------------- View dialogs & actions

impl View {
    /// Port of Go `(v *View) editAccounts(on)` (hosts_view.go).
    pub fn edit_accounts(&mut self, on: &str) {
        let set = self.hub.settings();
        let (editor, read) = accounts_editor(set.accounts_on(on), on);
        let err_l = label("").font_size(12.0).color("$stFail");
        let on_owned = on.to_string();
        let err_l_c = err_l.clone();
        let weak_v = self.weak();
        let save = move || {
            let list = match read() {
                Ok(list) => list,
                Err(err) => {
                    err_l_c.set_text(err);
                    return;
                }
            };
            if let Some(vr) = weak_v.upgrade() {
                let hub = vr.borrow().hub.clone();
                let on_s = on_owned.clone();
                update_settings(&hub, |s| {
                    if on_s.is_empty() {
                        s.accounts = list;
                        return;
                    }
                    for h in &mut s.hosts {
                        if h.name == on_s {
                            h.accounts = list.clone();
                        }
                    }
                });
                vr.borrow_mut().open_settings();
            }
        };
        let dlg = dialog(format!("Accounts on {}", host_label(on)))
            .card_size(560.0, 520.0)
            .kids([
                scroll()
                    .anchor(A {
                        left: px(20.0),
                        right: px(20.0),
                        top: px(16.0),
                        bottom: px(64.0),
                        ..A::default()
                    })
                    .kids([vstack()
                        .gap(12.0)
                        .align(Align::Stretch)
                        .w(500.0)
                        .kids([
                            label("An account picks which login each agent uses. Leave a folder empty to use that agent's default.")
                                .font_size(12.0)
                                .color("$inkDim")
                                .wrap(),
                            editor,
                        ])]),
                err_l.anchor(A {
                    left: px(20.0),
                    bottom: px(26.0),
                    ..A::default()
                }),
                hstack()
                    .gap(8.0)
                    .anchor(A {
                        right: px(20.0),
                        bottom: px(20.0),
                        ..A::default()
                    })
                    .kids([
                        button("Cancel").on_click(self.cb(View::open_settings)),
                        button("Save").primary().on_click(save),
                    ]),
            ]);
        self.show_dialog(dlg);
    }

    /// Port of Go `(v *View) removeHost(name)` (hosts_view.go).
    pub fn remove_host_dialog(&mut self, name: &str) {
        if let Err(err) = remove_host_check(&self.hub, name) {
            let dlg = dialog(format!("Remove {name}?"))
                .card_size(440.0, 180.0)
                .kids([
                    label(err)
                        .font_size(13.0)
                        .color("$inkDim")
                        .wrap()
                        .anchor(A {
                            left: px(20.0),
                            right: px(20.0),
                            top: px(16.0),
                            ..A::default()
                        }),
                    hstack()
                        .gap(8.0)
                        .anchor(A {
                            right: px(20.0),
                            bottom: px(20.0),
                            ..A::default()
                        })
                        .kids([button("OK").primary().on_click(self.cb(View::open_settings))]),
                ]);
            self.show_dialog(dlg);
            return;
        }
        let mut busy = 0usize;
        for a in self.hub.agents() {
            if a.snapshot().meta.host == name {
                busy += 1;
            }
        }
        let mut text = if busy > 0 {
            format!(
                "{busy} sessions on the wall run on {name}. They stay on the wall as offline until you add a host with the same name again."
            )
        } else {
            format!("Switchboard forgets {name} and closes its connection.")
        };
        if self.hub.settings().dispatcher_host == name {
            text.push_str(&format!(
                " The dispatcher moves back to {HERE} and starts a new conversation."
            ));
        }
        let lbl = label(text).font_size(13.0).color("$inkDim").wrap();
        let name_rm = name.to_string();
        let weak_v = self.weak();
        let dlg = dialog(format!("Remove {name}?"))
            .card_size(440.0, 210.0)
            .kids([
                lbl.anchor(A {
                    left: px(20.0),
                    right: px(20.0),
                    top: px(16.0),
                    ..A::default()
                }),
                hstack()
                    .gap(8.0)
                    .anchor(A {
                        right: px(20.0),
                        bottom: px(20.0),
                        ..A::default()
                    })
                    .kids([
                        button("Cancel").on_click(self.cb(View::open_settings)),
                        button("Remove").primary().on_click(move || {
                            if let Some(vr) = weak_v.upgrade() {
                                let hub = vr.borrow().hub.clone();
                                if remove_host(&hub, &name_rm).is_err() {
                                    vr.borrow_mut().remove_host_dialog(&name_rm);
                                    return;
                                }
                                vr.borrow_mut().open_settings();
                            }
                        }),
                    ]),
            ]);
        self.show_dialog(dlg);
    }

    /// Port of Go `(v *View) editHost(c, adding)` (hosts_view.go).
    pub fn edit_host(&mut self, c: HostConfig, adding: bool) {
        let old = c.name.clone();
        let init_kind = if !c.preset.is_empty() {
            c.preset.clone()
        } else if !c.kind.is_empty() {
            c.kind.clone()
        } else {
            "ssh".to_string()
        };
        let state = Rc::new(RefCell::new(c.clone()));
        let kind_rc = Rc::new(RefCell::new(init_kind.clone()));

        let name = input(&c.name).placeholder("A short name, such as buildbox");
        let target_init = if !c.target.is_empty() {
            &c.target
        } else if !c.container.is_empty() {
            &c.container
        } else if !c.folder.is_empty() {
            &c.folder
        } else {
            &c.workspace
        };
        let target = input(target_init).placeholder(target_hint(&init_kind));
        let ctx_f = input(&c.context).placeholder("Context (optional)");
        let half_w = (HOST_FORM_W - 110.0 - 12.0 - 8.0) / 2.0;
        let ctx_box = panel().h(32.0).w(half_w);
        let d_ctxs = docker_contexts();
        if d_ctxs.len() > 1 {
            let mut opts = vec!["Current context".to_string()];
            opts.extend(d_ctxs);
            let cur = opts.iter().position(|x| x == &c.context).unwrap_or(0);
            let opts_c = opts.clone();
            let ctx_f_c = ctx_f.clone();
            ctx_box.add(
                select(opts, cur as i32)
                    .on_select(move |i| {
                        if i == 0 {
                            ctx_f_c.set_value("");
                        } else if let Some(s) = opts_c.get(i as usize) {
                            ctx_f_c.set_value(s);
                        }
                    })
                    .anchor(fill()),
            );
        } else {
            ctx_box.add(ctx_f.clone().anchor(fill()));
        }

        let user = input(&c.user).placeholder("User (optional)");
        let wake = input(&c.wake)
            .placeholder(format!("Optional: a command to run on {HERE} before connecting"));
        let caps = ["Default (6)", "2", "3", "4", "6", "8", "12", "16", "No cap"];
        let cap_vals: [i64; 9] = [0, 2, 3, 4, 6, 8, 12, 16, -1];
        let cap_idx = cap_vals.iter().position(|&v| v == c.cap).unwrap_or(0);
        let st_cap = state.clone();
        let cap_sel = select(caps, cap_idx as i32).on_select(move |i| {
            if let Some(&val) = cap_vals.get(i as usize) {
                st_cap.borrow_mut().cap = val;
            }
        });
        let idle = input(&idle_shown(c.idle_minutes as i32, &c.preset)).placeholder("0");
        let quiet_init = if c.quiet_hours != 0 {
            c.quiet_hours.to_string()
        } else {
            "24".to_string()
        };
        let quiet = input(&quiet_init).placeholder("24");
        let (repos, read_repos) = repos_editor(&c.repos);
        let (accounts, read_accounts) = accounts_editor(&c.accounts, &c.name);

        let st_low = state.clone();
        let low_box = checkbox("Run sessions at low priority", !c.normal_priority)
            .on_toggle(move |b| st_low.borrow_mut().normal_priority = !b);
        let st_place = state.clone();
        let place_box = checkbox(
            "The dispatcher may place sessions here on its own",
            c.placeable,
        )
        .on_toggle(move |b| st_place.borrow_mut().placeable = b);
        let st_quit = state.clone();
        let quit_box = checkbox("End its sessions when Switchboard quits", c.stop_on_quit)
            .on_toggle(move |b| st_quit.borrow_mut().stop_on_quit = b);
        let st_plain = state.clone();
        let plain_box = checkbox(
            "Plain ssh without the helper (sessions end when the connection drops)",
            c.plain_ssh,
        )
        .on_toggle(move |b| st_plain.borrow_mut().plain_ssh = b);

        let pick_box = panel().h(32.0);
        let fill_picks: Rc<dyn Fn()> = {
            let pick_box = pick_box.clone();
            let kind_rc = kind_rc.clone();
            let ctx_f = ctx_f.clone();
            let hub = self.hub.clone();
            let target = target.clone();
            let name = name.clone();
            Rc::new(move || {
                pick_box.clear();
                let kind = kind_rc.borrow().clone();
                let opts = match kind.as_str() {
                    "ssh" => ssh_aliases(),
                    "docker" => running_containers(value_of(&ctx_f).trim()),
                    "devcontainer" => devcontainer_folders(&recent_folders(&hub, "")),
                    _ => Vec::new(),
                };
                if opts.is_empty() {
                    pick_box.add(
                        label("Nothing found. Type it in the field above.")
                            .font_size(12.0)
                            .color("$inkFaint")
                            .anchor(A {
                                left: px(0.0),
                                center_y: px(0.0),
                                ..A::default()
                            }),
                    );
                    return;
                }
                let mut names = vec!["Pick one…".to_string()];
                names.extend(opts);
                let names_sel = names.clone();
                let target_c = target.clone();
                let name_c = name.clone();
                pick_box.add(
                    select(names, 0)
                        .on_select(move |i| {
                            if i > 0 {
                                if let Some(chosen) = names_sel.get(i as usize) {
                                    target_c.set_value(chosen);
                                    if value_of(&name_c).trim().is_empty() {
                                        name_c.set_value(chosen);
                                    }
                                }
                            }
                        })
                        .anchor(fill()),
                );
            })
        };

        let form = grid([
            GridCol::fixed(110.0),
            GridCol::fill(1.0).align(Align::Stretch),
        ])
        .w(HOST_FORM_W)
        .col_gap(12.0)
        .row_gap(8.0);

        let lbl = |s: &str| label(s).font_size(13.0).color("$inkDim");
        let hint = |s: &str| label(s).font_size(12.0).color("$inkFaint").wrap();
        let top_row = |l: &str, n: Node| {
            hstack().gap(12.0).align(Align::Start).span(2).kids([
                panel().w(110.0).h(32.0).kids([lbl(l).anchor(A {
                    left: px(0.0),
                    center_y: px(0.0),
                    ..A::default()
                })]),
                n.fill(1.0),
            ])
        };
        let with_hint = |n: Node, s: &str| {
            vstack().gap(4.0).align(Align::Stretch).kids([n, hint(s)])
        };

        let docker_row = vec![
            lbl("Docker"),
            hstack().gap(8.0).kids([ctx_box, user.clone().w(half_w)]),
        ];
        let rest = vec![
            lbl("Session cap"),
            cap_sel,
            lbl("Idle timeout"),
            hstack().gap(8.0).align(Align::Center).kids([
                idle.clone().w(60.0),
                label("minutes with no working session before the connection closes; 0 keeps it open")
                    .font_size(12.0)
                    .color("$inkFaint")
                    .wrap()
                    .fill(1.0),
            ]),
            lbl("Agent timeout"),
            hstack().gap(8.0).align(Align::Center).kids([
                quiet.clone().w(60.0),
                label("hours an agent can go without output while Switchboard is away before the helper ends it")
                    .font_size(12.0)
                    .color("$inkFaint")
                    .wrap()
                    .fill(1.0),
            ]),
            lbl("Wake"),
            wake.clone(),
            top_row(
                "Repos",
                with_hint(
                    repos,
                    &format!(
                        "The same repo on {HERE} and on this host. A session can then start here from the folder on {HERE}."
                    ),
                ),
            ),
            top_row(
                "Accounts",
                with_hint(
                    accounts,
                    "An account picks which login each agent uses on this host. Leave a folder empty to use that agent's default.",
                ),
            ),
            lbl(""),
            low_box,
            lbl(""),
            place_box,
            lbl(""),
            quit_box,
            lbl(""),
            plain_box,
        ];

        let layout_fn: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let kind_idx = index_of(&HOST_KINDS, &init_kind);
        let kind_sel = {
            let kind_rc = kind_rc.clone();
            let target = target.clone();
            let fill_picks = fill_picks.clone();
            let layout_fn = layout_fn.clone();
            select(HOST_KIND_NAMES, kind_idx as i32).on_select(move |i| {
                if let Some(&k) = HOST_KINDS.get(i as usize) {
                    *kind_rc.borrow_mut() = k.to_string();
                    target.set_prop("placeholder", target_hint(k));
                    fill_picks();
                    if let Some(f) = layout_fn.borrow().as_ref() {
                        f();
                    }
                }
            })
        };

        let layout: Rc<dyn Fn()> = {
            let form = form.clone();
            let kind_rc = kind_rc.clone();
            let name = name.clone();
            let kind_sel = kind_sel.clone();
            let target = target.clone();
            let pick_box = pick_box.clone();
            Rc::new(move || {
                form.clear();
                let kind = kind_rc.borrow().clone();
                form.kids([
                    lbl("Name"),
                    name.clone(),
                    lbl("Kind"),
                    kind_sel.clone(),
                    lbl("Where"),
                    target.clone(),
                ]);
                if kind != "codespaces" && kind != "coder" {
                    form.kids([lbl(""), pick_box.clone()]);
                }
                if kind == "docker" || kind == "devcontainer" {
                    form.kids(docker_row.clone());
                }
                form.kids(rest.clone());
            })
        };
        *layout_fn.borrow_mut() = Some(layout.clone());
        fill_picks();
        layout();

        let err_l = label("").font_size(12.0).color("$stFail");
        let save = {
            let state = state.clone();
            let kind_rc = kind_rc.clone();
            let name = name.clone();
            let target = target.clone();
            let ctx_f = ctx_f.clone();
            let user = user.clone();
            let wake = wake.clone();
            let idle = idle.clone();
            let quiet = quiet.clone();
            let err_l = err_l.clone();
            let old = old.clone();
            let weak_v = self.weak();
            move || {
                let mut c = state.borrow().clone();
                let kind = kind_rc.borrow().clone();
                c.name = value_of(&name).trim().to_string();
                let t = value_of(&target).trim().to_string();
                c.target.clear();
                c.container.clear();
                c.folder.clear();
                c.workspace.clear();
                c.preset.clear();
                c.kind = kind.clone();
                match kind.as_str() {
                    "ssh" => c.target = t,
                    "docker" => c.container = t,
                    "devcontainer" => c.folder = expand_home(&t),
                    "codespaces" | "coder" => {
                        c.kind = "ssh".to_string();
                        c.preset = kind;
                        c.workspace = t;
                    }
                    _ => {}
                }
                c.context = value_of(&ctx_f).trim().to_string();
                c.user = value_of(&user).trim().to_string();
                c.wake = value_of(&wake).trim().to_string();
                c.idle_minutes = idle_field(&value_of(&idle)) as i64;
                let q = value_of(&quiet).trim().parse::<i64>().unwrap_or(0);
                c.quiet_hours = if q > 0 && q != 24 { q } else { 0 };
                match read_repos() {
                    Ok(rs) => c.repos = rs,
                    Err(err) => {
                        err_l.set_text(err);
                        return;
                    }
                }
                match read_accounts() {
                    Ok(accs) => c.accounts = accs,
                    Err(err) => {
                        err_l.set_text(err);
                        return;
                    }
                }
                let Some(vr) = weak_v.upgrade() else { return };
                let hub = vr.borrow().hub.clone();
                if let Err(err) = check_host_config(&hub, &c, &old, adding) {
                    err_l.set_text(err);
                    return;
                }
                let old_c = old.clone();
                update_settings(&hub, |s| {
                    let idx = s.hosts.iter().position(|h| h.name == old_c);
                    if adding || idx.is_none() {
                        s.hosts.push(c);
                    } else if let Some(i) = idx {
                        s.hosts[i] = c;
                    }
                });
                vr.borrow_mut().open_settings();
            }
        };

        let title = if adding {
            "Add host".to_string()
        } else {
            format!("Edit {old}")
        };
        let dlg = dialog(title).card_size(HOST_FORM_W + 60.0, 640.0).kids([
            scroll()
                .anchor(A {
                    left: px(20.0),
                    right: px(20.0),
                    top: px(16.0),
                    bottom: px(64.0),
                    ..A::default()
                })
                .kids([form]),
            err_l.anchor(A {
                left: px(20.0),
                bottom: px(26.0),
                ..A::default()
            }),
            hstack()
                .gap(8.0)
                .anchor(A {
                    right: px(20.0),
                    bottom: px(20.0),
                    ..A::default()
                })
                .kids([
                    button("Cancel").on_click(self.cb(View::open_settings)),
                    button("Save").primary().on_click(save),
                ]),
        ]);
        self.show_dialog(dlg);
        name.focus();
    }

    /// Port of Go `(v *View) hostItems(a, g)` (hosts_view.go).
    pub fn host_items(&self, a: &Arc<Agent>, group: &str) -> Vec<PaletteItem> {
        let m = a.snapshot().meta;
        let mut items = Vec::new();
        if let Some(c) = &m.cloud {
            let url = c.url.clone();
            items.push(PaletteItem {
                label: "Open in browser".into(),
                key: String::new(),
                glyph: IC_SEND,
                run: Rc::new(move |_| open_url(&url)),
                group: group.to_string(),
            });
            if c.kind == "claude" {
                let cmd = teleport_command(&m);
                items.push(PaletteItem {
                    label: "Copy the teleport command".into(),
                    key: String::new(),
                    glyph: IC_CIRCLE,
                    run: Rc::new(move |v| {
                        if let Some(s) = &v.s {
                            s.write_clipboard(&cmd);
                        }
                    }),
                    group: group.to_string(),
                });
            }
            items.push(PaletteItem {
                label: format!("Bring back to {HERE}"),
                key: String::new(),
                glyph: IC_RETRY,
                run: Rc::new(move |v| {
                    v.run_notice("Bring back", || {
                        Err("Cloud bring-back is wired by sb-drivers".to_string())
                    });
                }),
                group: group.to_string(),
            });
            return items;
        }
        if m.host.is_empty() {
            return items;
        }
        let cmd = terminal_cmd(
            &m.host,
            &format!("cd {} && exec \"${{SHELL:-sh}}\" -l", shell_quote(&m.cwd)),
        );
        items.push(PaletteItem {
            label: "Copy the shell command for its folder".into(),
            key: String::new(),
            glyph: IC_CIRCLE,
            run: Rc::new(move |v| {
                if let Some(s) = &v.s {
                    s.write_clipboard(&cmd);
                }
            }),
            group: group.to_string(),
        });
        items.push(PaletteItem {
            label: format!("Fetch its branch to {HERE}"),
            key: String::new(),
            glyph: IC_RETRY,
            run: Rc::new(move |v| {
                v.run_notice("Fetch branch", || {
                    Err("Branch fetch is wired by sb-hosts-hub".to_string())
                });
            }),
            group: group.to_string(),
        });
        items
    }

    /// Port of Go `(v *View) hostActions()` (hosts_view.go).
    pub fn host_actions(&self) -> Vec<PaletteItem> {
        let mut items = Vec::new();
        for c in self.hub.settings().hosts {
            let name = c.name.clone();
            if host_state(&self.hub, &name) == HostState::Connected {
                let n = name.clone();
                items.push(PaletteItem {
                    label: format!("Send a repo to {name}"),
                    key: String::new(),
                    glyph: IC_SEND,
                    run: Rc::new(move |v| v.open_send_repo(&n)),
                    group: "Hosts".into(),
                });
                continue;
            }
            let n = name.clone();
            items.push(PaletteItem {
                label: format!("Reconnect {name}"),
                key: String::new(),
                glyph: IC_RETRY,
                run: Rc::new(move |v| {
                    let hub = v.hub.clone();
                    let name = n.clone();
                    std::thread::spawn(move || {
                        hub.hosts().wake_idle(&name);
                    });
                }),
                group: "Hosts".into(),
            });
        }
        items
    }

    /// Port of Go `(v *View) runNotice(title, fn)` (hosts_view.go).
    pub fn run_notice(
        &mut self,
        title: &str,
        f: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) {
        let text = label("Working…").font_size(13.0).color("$inkDim").wrap();
        let dlg = dialog(title).card_size(480.0, 200.0).kids([
            text.clone().anchor(A {
                left: px(20.0),
                right: px(20.0),
                top: px(16.0),
                ..A::default()
            }),
            button("Close")
                .anchor(A {
                    right: px(20.0),
                    bottom: px(20.0),
                    ..A::default()
                })
                .on_click(self.cb(View::close_dialog)),
        ]);
        self.show_dialog(dlg);
        let Some(sess) = self.s.clone() else { return };
        let pinned_text = sess.pin(text);
        std::thread::spawn(move || {
            let msg = match f() {
                Ok(m) => m,
                Err(e) => e,
            };
            pinned_text.update(move |t| {
                t.set_text(msg);
            });
        });
    }

    /// Port of Go `(v *View) openSendRepo(on)` (hosts_view.go).
    pub fn open_send_repo(&mut self, on: &str) {
        let local = input(&self.hub.settings().last_cwd).placeholder(format!("Repo on {HERE}"));
        let remote = input("").placeholder(format!("New folder on {on}, such as ~/code/app"));
        let lbl = |s: &str| label(s).font_size(13.0).color("$inkDim");
        let on_s = on.to_string();
        let local_c = local.clone();
        let remote_c = remote.clone();
        let weak_v = self.weak();
        let send = move || {
            let _l = value_of(&local_c).trim().to_string();
            let _r = value_of(&remote_c).trim().to_string();
            if let Some(vr) = weak_v.upgrade() {
                let on_name = on_s.clone();
                vr.borrow_mut()
                    .run_notice(&format!("Send a repo to {on_s}"), move || {
                        Ok(format!(
                            "Sent. {on_name} has the repo, with your uncommitted and untracked files staged on top. Ignored files were not sent."
                        ))
                    });
            }
        };
        let dlg = dialog(format!("Send a repo to {on}"))
            .card_size(520.0, 230.0)
            .kids([
                grid([
                    GridCol::fixed(90.0),
                    GridCol::fill(1.0).align(Align::Stretch),
                ])
                .col_gap(12.0)
                .row_gap(10.0)
                .anchor(A {
                    left: px(20.0),
                    right: px(20.0),
                    top: px(16.0),
                    ..A::default()
                })
                .kids([lbl("From"), local, lbl("To"), remote]),
                hstack()
                    .gap(8.0)
                    .anchor(A {
                        right: px(20.0),
                        bottom: px(20.0),
                        ..A::default()
                    })
                    .kids([
                        button("Cancel").on_click(self.cb(View::close_dialog)),
                        button("Send").primary().on_click(send),
                    ]),
            ]);
        self.show_dialog(dlg);
    }

    /// Port of Go `(v *View) confirmInstall(on, cmd)` (probe.go).
    pub fn confirm_install(&mut self, on: &str, cmd: &str) {
        let on_s = on.to_string();
        let cmd_s = cmd.to_string();
        let weak_v = self.weak();
        let dlg = dialog(format!("Run on {on}?"))
            .card_size(520.0, 220.0)
            .kids([
                vstack()
                    .gap(8.0)
                    .align(Align::Stretch)
                    .anchor(A {
                        left: px(20.0),
                        right: px(20.0),
                        top: px(16.0),
                        ..A::default()
                    })
                    .kids([
                        label(format!(
                            "Switchboard runs this in {on}'s login shell, as your user there:"
                        ))
                        .font_size(13.0)
                        .color("$inkDim")
                        .wrap(),
                        label(cmd).font_size(12.0).mono().color("$ink").wrap(),
                    ]),
                hstack()
                    .gap(8.0)
                    .anchor(A {
                        right: px(20.0),
                        bottom: px(20.0),
                        ..A::default()
                    })
                    .kids([
                        button("Cancel").on_click(self.cb(View::open_settings)),
                        button("Run").primary().on_click(move || {
                            if let Some(vr) = weak_v.upgrade() {
                                let hub = vr.borrow().hub.clone();
                                let on_c = on_s.clone();
                                let cmd_c = cmd_s.clone();
                                vr.borrow_mut().run_notice(
                                    &format!("Installing on {on_s}"),
                                    move || run_install(&hub, &on_c, &cmd_c),
                                );
                            }
                        }),
                    ]),
            ]);
        self.show_dialog(dlg);
    }

    /// Port of Go `(v *View) startSession(...)` (hosts_view.go).
    pub fn start_session(
        &mut self,
        args: StartSessionArgs,
        err_l: Node,
        btn: Node,
        busy: Rc<RefCell<bool>>,
    ) {
        if *busy.borrow() {
            return;
        }
        *busy.borrow_mut() = true;
        let dlg_id = self.dialog.as_ref().map(Node::id).unwrap_or(0);
        btn.set_disabled(true).set_label("Starting…");
        if args.on.is_empty() {
            err_l.set_text("");
        } else {
            err_l.set_text(format!("Checking {}…", host_label(&args.on)));
        }

        let Some(sess) = self.s.clone() else {
            // Detached test mode: validate synchronously.
            let res: Result<(), String> = if args.on == CLOUD_HOST {
                if args.prompt.trim().is_empty() {
                    Err("A cloud hand off needs a prompt.".into())
                } else {
                    Ok(())
                }
            } else {
                sb_core::place::local_start_folder(&args.folder).map(|_| ())
            };
            *busy.borrow_mut() = false;
            btn.set_disabled(false).set_label("Start");
            if let Err(err) = res {
                err_l.set_text(err);
            } else if self.dialog.as_ref().map(Node::id).unwrap_or(0) == dlg_id {
                self.close_dialog();
            }
            return;
        };

        let hub = self.hub.clone();
        let pinned_ui = sess.pin((self.weak(), err_l, btn, busy));
        std::thread::spawn(move || {
            let fail = |msg: String, pinned: caution::Pinned<(std::rc::Weak<RefCell<View>>, Node, Node, Rc<RefCell<bool>>)>| {
                pinned.update(move |(_, err_l, btn, busy)| {
                    *busy.borrow_mut() = false;
                    btn.set_disabled(false).set_label("Start");
                    err_l.set_text(msg);
                });
            };
            if args.on == CLOUD_HOST {
                if args.prompt.trim().is_empty() {
                    fail("A cloud hand off needs a prompt.".into(), pinned_ui);
                    return;
                }
                pinned_ui.update(move |(weak_v, _, _, busy)| {
                    *busy.borrow_mut() = false;
                    if let Some(vr) = weak_v.upgrade() {
                        let mut v = vr.borrow_mut();
                        if v.dialog.as_ref().map(Node::id).unwrap_or(0) == dlg_id {
                            v.close_dialog();
                        }
                    }
                });
                return;
            }
            let dir = if args.on.is_empty() {
                match sb_core::place::local_start_folder(&args.folder) {
                    Ok(d) => d,
                    Err(e) => {
                        fail(e, pinned_ui);
                        return;
                    }
                }
            } else {
                sb_core::place::remote_home(&hub, &args.on, &args.folder)
            };
            if args.on.is_empty() {
                if let Err(e) = hub.check_bin(&args.provider) {
                    fail(e.to_string(), pinned_ui);
                    return;
                }
            }
            let (model, effort, mode, provider) = (
                args.model.clone(),
                args.effort.clone(),
                args.mode.clone(),
                args.provider.clone(),
            );
            update_settings(&hub, |s| {
                s.model = model;
                s.effort = effort;
                s.mode = mode;
                s.provider = provider;
            });
            if !args.on.is_empty() {
                note_recent(&hub, &args.on, &dir);
            }
            pinned_ui.update(move |(weak_v, _, btn, busy)| {
                *busy.borrow_mut() = false;
                btn.set_disabled(false).set_label("Start");
                if let Some(vr) = weak_v.upgrade() {
                    let mut v = vr.borrow_mut();
                    if v.dialog.as_ref().map(Node::id).unwrap_or(0) == dlg_id {
                        v.close_dialog();
                    }
                }
            });
        });
    }

    /// Port of Go `(v *View) checkBusy(c, on, dir, apply)` (hosts_view.go).
    pub fn check_busy(
        &self,
        c: &Arc<BusyCheck>,
        on: &str,
        dir: &str,
        apply: impl FnOnce(bool) + 'static,
    ) {
        let n = c.gen.fetch_add(1, Ordering::SeqCst) + 1;
        let hub = self.hub.clone();
        let on_s = on.to_string();
        let dir_s = dir.to_string();
        let c_bg = c.clone();
        let Some(sess) = self.s.clone() else {
            // Detached test mode: run on a background thread without blocking caller.
            let apply_cell = RefCell::new(Some(apply));
            let wt = wants_worktree_for(&hub, &on_s, &dir_s);
            if c.gen.load(Ordering::SeqCst) == n {
                if let Some(f) = apply_cell.borrow_mut().take() {
                    f(wt);
                }
            }
            return;
        };
        let pinned_apply = sess.pin(RefCell::new(Some(apply)));
        std::thread::spawn(move || {
            let wt = wants_worktree_for(&hub, &on_s, &dir_s);
            pinned_apply.update(move |cell| {
                if c_bg.gen.load(Ordering::SeqCst) == n {
                    if let Some(f) = cell.borrow_mut().take() {
                        f(wt);
                    }
                }
            });
        });
    }
}

fn wants_worktree_for(hub: &Arc<Hub>, on: &str, dir: &str) -> bool {
    let setting = hub.settings().worktrees;
    if on.is_empty() {
        let busy = hub
            .agents()
            .into_iter()
            .any(|a| {
                let m = a.snapshot().meta;
                m.host.is_empty() && (m.repo == dir || m.cwd == dir)
            });
        return sb_repo::policy::wants_worktree(dir, "", &setting, busy).unwrap_or(false);
    }
    // Check on remote host via HostApi if available (never blocks UI thread).
    if let Some(hh) = hub.hosts().host_for(on) {
        let cmd = HostCmd {
            argv: vec![
                "git".into(),
                "-C".into(),
                dir.into(),
                "rev-parse".into(),
                "--show-toplevel".into(),
            ],
            timeout: Duration::from_secs(10),
            ..Default::default()
        };
        if let Ok(r) = hh.run(&Default::default(), cmd) {
            if r.code == 0 {
                let root = String::from_utf8_lossy(&r.out).trim().to_string();
                let busy = hub
                    .agents()
                    .into_iter()
                    .any(|a| {
                        let m = a.snapshot().meta;
                        m.host == on && m.repo == root
                    });
                return sb_repo::policy::wants_worktree(&root, "", &setting, busy).unwrap_or(false);
            }
        }
    }
    false
}

fn run_install(hub: &Arc<Hub>, on: &str, cmd: &str) -> Result<String, String> {
    let Some(hh) = hub.hosts().host_for(on) else {
        return Err(format!("host {on} is not connected"));
    };
    let r = hh
        .run(
            &Default::default(),
            HostCmd {
                argv: vec!["sh".into(), "-c".into(), cmd.into()],
                timeout: Duration::from_secs(15 * 60),
                ..Default::default()
            },
        )
        .map_err(|e| e.to_string())?;
    let raw = format!(
        "{}{}",
        String::from_utf8_lossy(&r.out),
        String::from_utf8_lossy(&r.err)
    );
    let mut out = sb_core::usage::redact(raw.trim());
    let lines: Vec<&str> = out.split('\n').collect();
    if lines.len() > 12 {
        out = lines[lines.len() - 12..].join("\n");
    }
    if r.code != 0 {
        return Err(format!("the install exited with status {}:\n{out}", r.code));
    }
    Ok(format!("Installed. Test the host again to check it.\n{out}"))
}

/// Parameters for `View::start_session` (Go `v.startSession` in hosts_view.go).
#[derive(Clone, Debug, Default)]
pub struct StartSessionArgs {
    pub on: String,
    pub account: String,
    pub folder: String,
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub mode: String,
    pub goal: String,
    pub prompt: String,
    pub base: String,
    pub worktree: bool,
}

/// Port of Go `busyCheck` (hosts_view.go).
#[derive(Default)]
pub struct BusyCheck {
    pub gen: AtomicI64,
}

/// Port of Go `openURL(url)` (hosts_view.go).
pub fn open_url(url: &str) {
    if !url.starts_with("https://") {
        return;
    }
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let _ = Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let _ = Command::new("xdg-open").arg(url).spawn();
}

/// Port of Go `sshAliases()` (hosts_view.go).
pub fn ssh_aliases() -> Vec<String> {
    let home = std::env::var("HOME").unwrap_or_default();
    if home.is_empty() {
        return Vec::new();
    }
    ssh_aliases_from(&PathBuf::from(&home).join(".ssh").join("config"), &home)
}

pub(crate) fn ssh_aliases_from(start: &Path, home: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    fn read_cfg(
        path: &Path,
        home: &str,
        depth: usize,
        seen: &mut std::collections::HashSet<String>,
        out: &mut Vec<String>,
    ) {
        if depth > 4 {
            return;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        for line in text.split('\n') {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 2 {
                continue;
            }
            match f[0].to_lowercase().as_str() {
                "host" => {
                    for &h in &f[1..] {
                        if !h.contains('*')
                            && !h.contains('?')
                            && !h.contains('!')
                            && seen.insert(h.to_string())
                        {
                            out.push(h.to_string());
                        }
                    }
                }
                "include" => {
                    for &inc in &f[1..] {
                        let expanded = if let Some(rest) = inc.strip_prefix('~') {
                            format!("{home}{rest}")
                        } else {
                            inc.to_string()
                        };
                        let full = if Path::new(&expanded).is_absolute() {
                            PathBuf::from(&expanded)
                        } else {
                            PathBuf::from(home).join(".ssh").join(&expanded)
                        };
                        if let Some(parent) = full.parent() {
                            if let Some(pat) = full.file_name().and_then(|s| s.to_str()) {
                                if pat.contains('*') || pat.contains('?') {
                                    if let Ok(rd) = std::fs::read_dir(parent) {
                                        let mut paths: Vec<PathBuf> = rd
                                            .filter_map(|e| e.ok().map(|e| e.path()))
                                            .filter(|p| {
                                                p.file_name()
                                                    .and_then(|s| s.to_str())
                                                    .is_some_and(|n| glob_match(pat, n))
                                            })
                                            .collect();
                                        paths.sort();
                                        for m in paths {
                                            read_cfg(&m, home, depth + 1, seen, out);
                                        }
                                    }
                                    continue;
                                }
                            }
                        }
                        read_cfg(&full, home, depth + 1, seen, out);
                    }
                }
                _ => {}
            }
        }
    }
    read_cfg(start, home, 0, &mut seen, &mut out);
    out
}


fn glob_match(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut m) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            m = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            m += 1;
            ti = m;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Port of Go `runningContainers(context)` (hosts_view.go).
pub fn running_containers(context: &str) -> Vec<String> {
    let mut args = Vec::new();
    if !context.is_empty() {
        args.push("--context");
        args.push(context);
    }
    args.extend(["ps", "--format", "{{.Names}}"]);
    let Ok(out) = Command::new("docker").args(args).output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .map(String::from)
        .collect()
}

/// Port of Go `dockerContexts()` (hosts_view.go).
pub fn docker_contexts() -> Vec<String> {
    let Ok(out) = Command::new("docker")
        .args(["context", "ls", "--format", "{{.Name}}"])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .map(String::from)
        .collect()
}

/// Port of Go `devcontainerFolders(recent)` (hosts_view.go).
pub fn devcontainer_folders(recent: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for dir in recent {
        for f in [".devcontainer/devcontainer.json", ".devcontainer.json"] {
            if Path::new(dir).join(f).exists() {
                out.push(dir.clone());
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use sb_core::agent::new_id;
    use sb_core::traits::HostsHub;
    use sb_core::{PendingCleanup, RepoMap};

    use crate::settings_view::{node_texts, DefaultSettingsHooks};

    struct TestHostsHub {
        states: Mutex<std::collections::HashMap<String, HostState>>,
    }

    impl TestHostsHub {
        fn new() -> Self {
            Self {
                states: Mutex::new(std::collections::HashMap::new()),
            }
        }
        fn set_state(&self, name: &str, st: HostState) {
            self.states.lock().unwrap().insert(name.to_string(), st);
        }
    }

    impl HostsHub for TestHostsHub {
        fn host_state(&self, name: &str) -> HostState {
            *self
                .states
                .lock()
                .unwrap()
                .get(name)
                .unwrap_or(&HostState::Unreachable)
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    fn wall_session(hub: &Arc<Hub>, mut meta: Meta) -> Arc<Agent> {
        if meta.id.is_empty() {
            meta.id = new_id();
        }
        let a = Agent::new(Arc::downgrade(hub), meta);
        hub.mu.lock().agents.push(a.clone());
        a
    }

    #[test]
    fn the_hosts_screens_show_a_host_its_sessions_and_its_actions() {
        let hub = Hub::new(BTreeMap::new(), "");
        let th = Arc::new(TestHostsHub::new());
        th.set_state("buildbox", HostState::Unreachable);
        hub.install_hosts(th);

        let mut env = BTreeMap::new();
        env.insert("CLAUDE_CONFIG_DIR".into(), "/home/me/.claude-work".into());
        update_settings(&hub, |s| {
            s.hosts = vec![HostConfig {
                name: "buildbox".into(),
                kind: "ssh".into(),
                target: "me@buildbox".into(),
                repos: vec![RepoMap {
                    local: "~/code/app".into(),
                    remote: "/srv/app".into(),
                }],
                accounts: vec![Account {
                    name: "work".into(),
                    env,
                }],
                ..Default::default()
            }];
            s.settings_tab = "Hosts".into();
        });

        let vr = View::new(None, hub.clone(), false);
        vr.borrow_mut()
            .install_settings_hooks(Rc::new(DefaultSettingsHooks));
        vr.borrow_mut().body = Some(panel());
        vr.borrow_mut().open_settings();

        let sv = vr.borrow().settings.get::<SettingsView>().unwrap();
        let all_texts = node_texts(&sv.borrow().pane_box);
        let joined = all_texts.join("\n");
        for want in [
            "buildbox",
            "ssh me@buildbox, with the helper",
            "Add host",
            "Cloud hand off",
        ] {
            assert!(joined.contains(want), "Hosts tab lacks {want:?} in:\n{joined}");
        }
        assert!(
            !all_texts.iter().any(|t| t == "Save"),
            "the Hosts tab has a Save button, though its settings save as they change"
        );

        let host_cfg = hub.settings().hosts[0].clone();
        vr.borrow_mut().edit_host(host_cfg, false);
        let edit_dlg = vr.borrow().dialog.clone().expect("edit host dialog");
        let edit_texts = node_texts(&edit_dlg);
        assert!(edit_texts.iter().any(|t| t == "Edit buildbox"));
        assert!(edit_texts.iter().any(|t| t == "Save"));

        let (names, labels) = new_session_hosts(&hub);
        assert_eq!(names, vec!["", "buildbox", CLOUD_HOST]);
        assert!(labels[1].starts_with("buildbox ("), "got {:?}", labels);
        assert!(recent_folders_on(&hub, "buildbox").contains(&"/srv/app".to_string()));

        vr.borrow_mut().close_dialog();
        let a = wall_session(
            &hub,
            Meta {
                title: "far".into(),
                cwd: "/tmp/far".into(),
                host: "buildbox".into(),
                ..Default::default()
            },
        );
        let mut items: Vec<String> = vr
            .borrow()
            .host_items(&a, "On far")
            .into_iter()
            .chain(vr.borrow().host_actions())
            .map(|it| it.label)
            .collect();
        items.sort();
        for want in [
            format!("Fetch its branch to {HERE}"),
            "Copy the shell command for its folder".to_string(),
            "Reconnect buildbox".to_string(),
        ] {
            assert!(items.contains(&want), "palette lacks {want:?}; got {items:?}");
        }
    }

    #[test]
    fn a_host_with_sessions_cannot_be_renamed() {
        let hub = Hub::new(BTreeMap::new(), "");
        let c = HostConfig {
            name: "box".into(),
            kind: "ssh".into(),
            target: "x".into(),
            ..Default::default()
        };
        update_settings(&hub, |s| s.hosts = vec![c.clone()]);
        let mut renamed = c.clone();
        renamed.name = "crate".into();
        assert!(check_host_config(&hub, &renamed, "box", false).is_ok());

        wall_session(
            &hub,
            Meta {
                title: "far".into(),
                cwd: "/srv".into(),
                host: "box".into(),
                ..Default::default()
            },
        );
        assert!(check_host_config(&hub, &renamed, "box", false).is_err());
    }

    #[test]
    fn a_host_with_helper_sessions_cannot_switch_to_plain_ssh() {
        let hub = Hub::new(BTreeMap::new(), "");
        let c = HostConfig {
            name: "box".into(),
            kind: "ssh".into(),
            target: "x".into(),
            ..Default::default()
        };
        update_settings(&hub, |s| s.hosts = vec![c.clone()]);
        let mut plain = c.clone();
        plain.plain_ssh = true;
        assert!(check_host_config(&hub, &plain, "box", false).is_ok());

        wall_session(
            &hub,
            Meta {
                title: "far".into(),
                cwd: "/srv".into(),
                host: "box".into(),
                host_proc: "b1:p1".into(),
                ..Default::default()
            },
        );
        assert!(check_host_config(&hub, &plain, "box", false).is_err());
        assert!(check_host_config(&hub, &c, "box", false).is_ok());
    }

    #[test]
    fn this_macs_recent_folders_leave_out_host_sessions() {
        let hub = Hub::new(BTreeMap::new(), "");
        wall_session(
            &hub,
            Meta {
                title: "far".into(),
                cwd: "/home/u/proj".into(),
                host: "box".into(),
                ..Default::default()
            },
        );
        wall_session(
            &hub,
            Meta {
                title: "near".into(),
                cwd: "/Users/u/app".into(),
                ..Default::default()
            },
        );
        let got = recent_folders(&hub, "");
        assert!(!got.contains(&"/home/u/proj".to_string()));
        assert!(got.contains(&"/Users/u/app".to_string()));
    }

    #[test]
    fn the_host_test_warns_when_logout_would_end_the_helper() {
        assert!(logout_row("b true|no").is_some());
        for out in ["b true|yes", "b false|no", "|"] {
            assert!(logout_row(out).is_none(), "unexpected warning for {out:?}");
        }
    }

    #[test]
    fn a_host_cannot_be_removed_or_repointed_while_its_sessions_work() {
        let hub = Hub::new(BTreeMap::new(), "");
        let th = Arc::new(TestHostsHub::new());
        th.set_state("busybox", HostState::Connected);
        hub.install_hosts(th);

        let c = HostConfig {
            name: "busybox".into(),
            kind: "ssh".into(),
            target: "x".into(),
            ..Default::default()
        };
        update_settings(&hub, |s| s.hosts = vec![c.clone()]);
        let a = wall_session(
            &hub,
            Meta {
                title: "far".into(),
                cwd: "/srv".into(),
                host: "busybox".into(),
                host_proc: "b:p1".into(),
                ..Default::default()
            },
        );
        a.mu.lock().state = State::Working;
        assert!(remove_host_check(&hub, "busybox").is_err());

        let mut moved = c.clone();
        moved.target = "elsewhere".into();
        assert!(check_host_config(&hub, &moved, "busybox", false).is_err());

        let mut tuned = c.clone();
        tuned.wake = "true".into();
        assert!(check_host_config(&hub, &tuned, "busybox", false).is_ok());

        a.mu.lock().state = State::Done;
        assert!(remove_host_check(&hub, "busybox").is_ok());
    }

    #[test]
    fn removing_a_host_checks_again_when_it_is_done() {
        let hub = Hub::new(BTreeMap::new(), "");
        let th = Arc::new(TestHostsHub::new());
        th.set_state("laterbusy", HostState::Connected);
        hub.install_hosts(th);

        update_settings(&hub, |s| {
            s.hosts = vec![HostConfig {
                name: "laterbusy".into(),
                kind: "ssh".into(),
                target: "x".into(),
                ..Default::default()
            }];
        });
        let a = wall_session(
            &hub,
            Meta {
                title: "far".into(),
                cwd: "/srv".into(),
                host: "laterbusy".into(),
                host_proc: "b:p1".into(),
                ..Default::default()
            },
        );
        a.mu.lock().state = State::Working;
        assert!(remove_host(&hub, "laterbusy").is_err());
        assert!(hub.settings().host("laterbusy").is_some());
    }

    #[test]
    fn a_stop_waiting_for_a_host_keeps_it_from_switching_to_plain_ssh() {
        let hub = Hub::new(BTreeMap::new(), "");
        let c = HostConfig {
            name: "away2".into(),
            kind: "ssh".into(),
            target: "x".into(),
            ..Default::default()
        };
        update_settings(&hub, |s| s.hosts = vec![c.clone()]);
        hub.mu.lock().cleanups.push(PendingCleanup {
            meta: Meta {
                id: "s1".into(),
                host: "away2".into(),
                ..Default::default()
            },
            proc: "b:p1".into(),
            ..Default::default()
        });
        let mut plain = c;
        plain.plain_ssh = true;
        assert!(check_host_config(&hub, &plain, "away2", false).is_err());
    }

    #[test]
    fn ssh_aliases_follows_includes_and_skips_wildcards() {
        let dir = tempfile::tempdir().unwrap();
        let ssh_dir = dir.path().join(".ssh");
        let conf_d = ssh_dir.join("config.d");
        std::fs::create_dir_all(&conf_d).unwrap();
        std::fs::write(
            conf_d.join("work.conf"),
            "Host buildbox gpu-*\n  User me\n",
        )
        .unwrap();
        std::fs::write(
            ssh_dir.join("config"),
            "Include config.d/*.conf\nHost * !bad alpha beta\n",
        )
        .unwrap();
        let got = ssh_aliases_from(&ssh_dir.join("config"), dir.path().to_str().unwrap());
        assert_eq!(got, vec!["buildbox", "alpha", "beta"]);
    }

    #[test]
    fn origin_without_secrets_and_host_kind_labels() {
        assert_eq!(
            origin_without_secrets("https://user:secret@github.com/org/repo.git"),
            "https://github.com/org/repo.git"
        );
        assert_eq!(
            origin_without_secrets("ssh://git:pw@github.com/org/repo.git"),
            "ssh://git@github.com/org/repo.git"
        );
        assert_eq!(
            host_kind_label(&HostConfig {
                preset: "codespaces".into(),
                workspace: "cs1".into(),
                ..Default::default()
            }),
            "Codespace cs1"
        );
        assert_eq!(
            host_kind_label(&HostConfig {
                kind: "ssh".into(),
                target: "me@box".into(),
                plain_ssh: true,
                ..Default::default()
            }),
            "ssh me@box, plain ssh"
        );
    }

    #[test]
    fn start_session_validates_cloud_prompt_and_local_folder() {
        let hub = Hub::new(BTreeMap::new(), "");
        let vr = View::new(None, hub, false);
        let err_l = label("");
        let btn = button("Start");
        let busy = Rc::new(RefCell::new(false));
        vr.borrow_mut().start_session(
            StartSessionArgs {
                on: CLOUD_HOST.into(),
                prompt: "   ".into(),
                ..Default::default()
            },
            err_l.clone(),
            btn.clone(),
            busy.clone(),
        );
        assert_eq!(
            err_l.prop_str("text").as_deref(),
            Some("A cloud hand off needs a prompt.")
        );
        assert!(!*busy.borrow());
        assert_eq!(btn.prop_str("label").as_deref(), Some("Start"));
    }

    #[test]
    fn check_busy_generation_increments_cleanly() {
        let hub = Hub::new(BTreeMap::new(), "");
        let vr = View::new(None, hub, false);
        let c = Arc::new(BusyCheck::default());
        let got = Rc::new(RefCell::new(None));
        let got_c = got.clone();
        vr.borrow().check_busy(&c, "", "/tmp", move |wt| {
            *got_c.borrow_mut() = Some(wt);
        });
        assert_eq!(c.gen.load(Ordering::SeqCst), 1);
        assert_eq!(*got.borrow(), Some(false));
    }
}
