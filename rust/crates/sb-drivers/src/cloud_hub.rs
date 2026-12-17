//! Hub-level cloud hand-off, polling, follow-ups, and bring-back flows
//! (ports of `cloud.go` lines 176–615 and `cloud_claude.go` lines 181–322).

use crate::cloud::*;
use crate::driver::{apply_cloud_on_agent, DriverHooks};
use crate::lifecycle;
use crate::local_host::{hub_bin, output_local_cmd};
use crate::util::{clip, new_id, one_line, short_path};
use parking_lot::Mutex;
use sb_core::agent::{Agent, Snapshot};
use sb_core::hub::Hub;
use sb_core::time::GoTime;
use sb_core::traits::HostCmd;
use sb_core::types::{CloudRef, CloudSettings, Cue, Entry, EntryKind, Meta, State};
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

static CODEX_HAND_OFF: OnceLock<Mutex<()>> = OnceLock::new();

fn codex_hand_off_lock() -> &'static Mutex<()> {
    CODEX_HAND_OFF.get_or_init(|| Mutex::new(()))
}

fn local_ops() -> sb_repo::Direct {
    sb_repo::Direct::default()
}

/// Go `sameRemote` (cloud.go).
pub fn same_remote(a: &str, b: &str) -> bool {
    let ka = sb_opmem::remote_key(a);
    !ka.is_empty() && ka == sb_opmem::remote_key(b)
}

/// Go `originWithoutSecrets` (transfer.go).
pub fn origin_without_secrets(raw: &str) -> String {
    let Some(scheme_end) = raw.find("://") else {
        return raw.to_string();
    };
    let scheme = &raw[..scheme_end];
    let rest = &raw[scheme_end + 3..];
    let path_start = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..path_start];
    let Some(at) = authority.rfind('@') else {
        return raw.to_string();
    };
    let userinfo = &authority[..at];
    let host_and_path = &rest[at + 1..];
    if scheme == "http" || scheme == "https" {
        format!("{scheme}://{host_and_path}")
    } else {
        let user = userinfo.split(':').next().unwrap_or("");
        format!("{scheme}://{user}@{host_and_path}")
    }
}

/// Go `cloudApprovalKey(prov, dir)` using the local git repo root + real path.
pub fn cloud_approval_key_for_dir(prov: &str, dir: &str) -> String {
    let root = local_ops().root(dir);
    let base = if root.is_empty() { dir.to_string() } else { root };
    let real = sb_repo::real_path(Path::new(&base)).to_string_lossy().into_owned();
    cloud_approval_key(prov, &real)
}

/// Go `checkCloudRepo(kind, top, set)` reading `origin` from the local repo.
pub fn check_cloud_repo_at(kind: &str, top: &str, set: &CloudSettings) -> anyhow::Result<()> {
    let origin = local_ops().git(top, &["remote", "get-url", "origin"]).ok();
    check_cloud_repo(
        kind,
        top,
        origin.as_deref(),
        set,
        &sb_opmem::remote_key,
        &origin_without_secrets,
    )
}

/// Go `titleFrom(prompt, dir)` (hub.go).
pub fn title_from(prompt: &str, dir: &str) -> String {
    for line in prompt.split('\n') {
        let line = line.trim();
        if !line.is_empty() {
            return clip(line, 40);
        }
    }
    Path::new(dir)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir.to_string())
}

/// Go `worktreeHome("")` (git.go).
pub fn worktree_home_local() -> String {
    let base = sb_platform::data_dir().unwrap_or_else(|_| std::env::temp_dir());
    base.join("switchboard").join("worktrees").to_string_lossy().into_owned()
}

/// Go `firstUser(a)` (cloud.go).
pub fn first_user(a: &Agent) -> String {
    for e in a.snapshot().entries {
        if e.kind == EntryKind::User {
            return e.text;
        }
    }
    String::new()
}

/// Go `Hub.cloudWorking` (cloud.go).
pub fn cloud_working(hub: &Arc<Hub>) -> i64 {
    hub.agents()
        .iter()
        .filter(|a| a.snapshot().meta.cloud.as_ref().is_some_and(|c| !c.done))
        .count() as i64
}

fn account_env_local(hub: &Hub, account: &str) -> Vec<String> {
    let set = hub.settings();
    sb_core::accounts::account_env(set.accounts_on(""), account, sb_core::accounts::expand_home)
}

/// Validates a local account name for a cloud hand-off (Go `mcpServer.startCloud`).
pub fn resolve_cloud_account(hub: &Hub, raw: &str) -> anyhow::Result<String> {
    let set = hub.settings();
    let (account, ok) = sb_core::accounts::resolve_account(set.accounts_on(""), raw);
    if !ok {
        let label = hub.hosts().host_label("");
        anyhow::bail!("{label} has no account named \"{account}\"; list_hosts shows the accounts");
    }
    Ok(account)
}

/// Go `codexTasks` (cloud.go).
pub fn codex_tasks(hub: &Hub, env_id: &str, account: &str) -> anyhow::Result<Vec<CodexTask>> {
    let out = output_local_cmd(HostCmd {
        argv: codex_list_argv(&hub_bin(hub, "", "codex"), env_id),
        env: account_env_local(hub, account),
        timeout: Duration::from_secs(60),
        ..Default::default()
    })
    .map_err(|e| anyhow::anyhow!("codex cloud list: {e}"))?;
    parse_codex_tasks(&out)
}

/// Go `Hub.StartCloud(m, prompt)`.
pub fn start_cloud(hub: &Arc<Hub>, m: Meta, prompt: &str) -> anyhow::Result<Arc<Agent>> {
    start_cloud_with(hub, m, prompt, &claude_cloud)
}

/// Injectable version of `start_cloud` (Go replaces `createClaudeCloud` in tests).
pub fn start_cloud_with(
    hub: &Arc<Hub>,
    mut m: Meta,
    prompt: &str,
    create_claude: &dyn Fn(&str, &str, &[String], &str, &str, Duration) -> anyhow::Result<String>,
) -> anyhow::Result<Arc<Agent>> {
    let set = hub.settings().cloud;
    let n = cloud_working(hub);
    if n >= set.cap() {
        anyhow::bail!("{n} cloud sessions are running, the cap set in Settings > Hosts > Cloud");
    }
    let clone = sb_core::accounts::expand_home(&m.cwd);
    let top = local_ops()
        .top(&clone)
        .map_err(|_| anyhow::anyhow!("{} is not in a git repository", m.cwd))?;
    let kind = sb_core::providers::provider_or_claude(&m.provider).to_string();
    check_cloud_repo_at(&kind, &top, &set)?;

    let mut cloud_ref = CloudRef { kind: kind.clone(), sent: GoTime::now(), ..Default::default() };
    let brief = prompt.to_string();
    match kind.as_str() {
        "claude" => {
            cloud_ref.want = format!("claude/switchboard-{}", &new_id()[..8]);
            let start = cloud_start_ref(&top)?;
            let id = create_claude(
                &hub_bin(hub, "", "claude"),
                &top,
                &account_env_local(hub, &m.account),
                &start,
                &hand_off_text(&brief, &cloud_ref.want),
                Duration::from_secs(120),
            )?;
            cloud_ref.id = id.clone();
            cloud_ref.url = format!("https://claude.ai/code/{id}");
            cloud_ref.status = "pending".into();
        }
        "codex" => {
            if set.codex_env.is_empty() {
                anyhow::bail!("no Codex cloud environment is set; add one in Settings > Hosts > Cloud");
            }
            let _guard = codex_hand_off_lock().lock();
            let before = codex_tasks(hub, &set.codex_env, &m.account)?;
            output_local_cmd(HostCmd {
                dir: top.clone(),
                argv: codex_exec_argv(&hub_bin(hub, "", "codex"), &set.codex_env, &brief),
                env: account_env_local(hub, &m.account),
                timeout: Duration::from_secs(120),
                ..Default::default()
            })
            .map_err(|e| anyhow::anyhow!("codex cloud exec: {e}"))?;
            let after_res = codex_tasks(hub, &set.codex_env, &m.account);
            let picked = after_res.and_then(|after| {
                let fresh: Vec<CodexTask> = after
                    .into_iter()
                    .filter(|t| !before.iter().any(|b| b.id == t.id))
                    .collect();
                pick_codex_task(&fresh, prompt)
            });
            match picked {
                Ok(t) => {
                    cloud_ref.id = t.id;
                    cloud_ref.url = t.url;
                    cloud_ref.status = t.status;
                }
                Err(err) => {
                    eprintln!("cloud {}: the task was sent but {err}", m.title);
                    cloud_ref.status =
                        format!("sent; Switchboard could not tell which Codex task it is: {err}");
                }
            }
        }
        other => {
            anyhow::bail!(
                "{} has no cloud hand off; use claude or codex",
                sb_core::providers::provider_name(other)
            );
        }
    }

    m.cwd = top.clone();
    m.cloud = Some(cloud_ref.clone());
    m.host.clear();
    if m.title.is_empty() {
        m.title = title_from(prompt, &top);
    }
    let a = lifecycle::new_agent(hub, m);
    {
        let mut i = a.mu.lock();
        i.add_entry(Entry { kind: EntryKind::User, text: prompt.into(), ..Default::default() });
        i.add_entry(Entry {
            kind: EntryKind::Note,
            text: handed_off_note(&cloud_ref.kind, &cloud_ref.url),
            ..Default::default()
        });
        i.state = State::Working;
        i.activity = "Starting in the cloud".into();
        i.turn_from = GoTime::now();
    }
    a.changed();
    hub.save();
    Ok(a)
}

/// Go `Hub.cloudSend` (cloud.go).
pub fn cloud_send(hub: &Arc<Hub>, a: &Arc<Agent>, text: &str) -> anyhow::Result<()> {
    let m = a.snapshot().meta;
    let Some(c) = m.cloud.as_ref() else {
        anyhow::bail!("this is not a cloud session");
    };
    if c.kind != "claude" {
        anyhow::bail!("{CODEX_FOLLOW_UP}");
    }
    let res = output_local_cmd(HostCmd {
        dir: m.cwd.clone(),
        argv: cloud_send_argv(&hub_bin(hub, "", "claude"), &c.id),
        stdin: text.as_bytes().to_vec(),
        env: account_env_local(hub, &m.account),
        timeout: Duration::from_secs(120),
        ..Default::default()
    });
    let (out, err_str) = match &res {
        Ok(b) => (b.as_slice(), None),
        Err(e) => (&[][..], Some(e.to_string())),
    };
    if let Some(msg) = send_error(out, err_str.as_deref()) {
        anyhow::bail!("{msg}");
    }
    cloud_followed_up(hub, a, text);
    Ok(())
}

/// Go `Hub.cloudFollowedUp` (cloud.go).
pub fn cloud_followed_up(hub: &Arc<Hub>, a: &Arc<Agent>, text: &str) {
    let m = a.snapshot().meta;
    let mut tip = String::new();
    if let Some(c) = &m.cloud {
        if c.kind == "claude" && !c.want.is_empty() {
            tip = match remote_tip(&m.cwd, &c.want) {
                Ok(t) => t,
                Err(_) => TIP_UNKNOWN.into(),
            };
        }
    }
    {
        let mut i = a.mu.lock();
        i.add_entry(Entry { kind: EntryKind::User, text: text.into(), ..Default::default() });
        i.cloud_echo.push(text.into());
        if let Some(c) = i.meta.cloud.as_mut() {
            c.done = false;
            c.since = tip;
            c.status = "pending".into();
        }
        i.state = State::Working;
        i.activity = "Sent to the cloud".into();
        i.pending.clear();
        i.turn_from = GoTime::now();
        i.cloud_next = GoTime::zero();
    }
    a.changed();
    let h = hub.clone();
    std::thread::spawn(move || h.save());
}

/// Go `Hub.pollCloud(now)` (cloud.go).
pub fn poll_cloud(hub: &Arc<Hub>, now: GoTime) {
    if hub.cloud_polling.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    let mut by_account: HashMap<String, Vec<Arc<Agent>>> = HashMap::new();
    for a in hub.agents() {
        let m = a.snapshot().meta;
        let Some(c) = m.cloud else { continue };
        if c.status == "archived" {
            continue;
        }
        let (read, tip) = {
            let mut i = a.mu.lock();
            let read = c.kind == "claude" && !now.before(&i.cloud_next);
            if read {
                let step = if c.done { CLOUD_IDLE_EVERY } else { CLOUD_ACTIVE_EVERY };
                i.cloud_next = now.add_std(step);
            }
            let tip = !c.done && !now.before(&i.cloud_tip_next);
            if tip {
                i.cloud_tip_next = now.add_std(CLOUD_IDLE_EVERY);
            }
            (read, tip)
        };
        if read {
            by_account.entry(m.account).or_default().push(a.clone());
        }
        if tip {
            let h2 = hub.clone();
            let a2 = a.clone();
            std::thread::spawn(move || check_cloud(&h2, &a2));
        }
    }
    let mut handles = Vec::new();
    for (account, list) in by_account {
        let h2 = hub.clone();
        handles.push(std::thread::spawn(move || read_claude_clouds(&h2, &account, &list)));
    }
    for h in handles {
        let _ = h.join();
    }
    hub.cloud_polling.store(false, Ordering::SeqCst);
}

/// Go `Hub.readClaudeClouds` (cloud_claude.go).
pub fn read_claude_clouds(hub: &Arc<Hub>, account: &str, list: &[Arc<Agent>]) {
    let ctl = match open_local_ctl(&hub_bin(hub, "", "claude"), &account_env_local(hub, account)) {
        Ok(c) => c,
        Err(e) => {
            for a in list {
                apply_cloud_read(hub, a, CloudRead { err: Some(e.to_string()), ..Default::default() });
            }
            return;
        }
    };
    for a in list {
        let id = match a.snapshot().meta.cloud {
            Some(c) => c.id,
            None => continue,
        };
        let seen_at = a.mu.lock().cloud_at.clone();
        let r = ctl.read(&id, &seen_at);
        apply_cloud_read(hub, a, r);
    }
    ctl.close();
}

fn push_report(hub: &Arc<Hub>, a: &Arc<Agent>, text: &str) {
    let m = a.snapshot().meta;
    if m.parent != "dispatcher" {
        return;
    }
    hub.mu.lock().reports.push(format!("{}: {text}", m.title));
}

/// Go `Hub.applyCloudRead` (cloud_claude.go).
pub fn apply_cloud_read(hub: &Arc<Hub>, a: &Arc<Agent>, r: CloudRead) {
    let ev = apply_cloud_on_agent(a, &r, &DriverHooks::default());
    a.changed();
    let s = a.snapshot();
    let kind = s.meta.cloud.as_ref().map(|c| c.kind.as_str()).unwrap_or("claude");
    match ev {
        CloudEvent::Needs => {
            hub.each(|v| v.cue(a, Cue::NeedsYou));
            push_report(hub, a, "needs the user");
        }
        CloudEvent::Finished => {
            hub.each(|v| v.cue(a, Cue::Done));
            push_report(hub, a, &format!("finished its turn in {}", cloud_name(kind)));
        }
        CloudEvent::Failed => {
            push_report(hub, a, &format!("failed in {}: {}", cloud_name(kind), one_line(&s.err)));
        }
        CloudEvent::Quiet => {}
    }
    if let Some(c) = &s.meta.cloud {
        if ev != CloudEvent::Quiet && c.done && !c.want.is_empty() {
            let h2 = hub.clone();
            let a2 = a.clone();
            std::thread::spawn(move || check_cloud(&h2, &a2));
        }
    }
    if ev != CloudEvent::Quiet || r.fresh {
        let h2 = hub.clone();
        std::thread::spawn(move || h2.save());
    }
}

/// Go `Agent.restoreCloud` (cloud_claude.go).
pub fn restore_cloud_agent(a: &Arc<Agent>) {
    let mut i = a.mu.lock();
    let Some(status) = i.meta.cloud.as_ref().map(|c| c.status.clone()) else { return };
    let (st, act, err) = restore_cloud(&status);
    i.state = st;
    if !act.is_empty() {
        i.activity = act.into();
    }
    if !err.is_empty() {
        i.err = err.into();
    }
}

/// Go `Hub.checkCloud` (cloud.go).
pub fn check_cloud(hub: &Arc<Hub>, a: &Arc<Agent>) {
    let m = a.snapshot().meta;
    let Some(c) = m.cloud.as_ref() else { return };
    let mut found = String::new();
    match c.kind.as_str() {
        "claude" => {
            if c.want.is_empty() {
                return;
            }
            let tip = match remote_tip(&m.cwd, &c.want) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("cloud {}: {e}", m.title);
                    return;
                }
            };
            if c.since == TIP_UNKNOWN && !tip.is_empty() {
                if let Some(cl) = a.mu.lock().meta.cloud.as_mut() {
                    cl.since = tip;
                }
                let h2 = hub.clone();
                std::thread::spawn(move || h2.save());
                return;
            }
            if tip.is_empty() || tip == c.since {
                return;
            }
            {
                let mut i = a.mu.lock();
                if let Some(cl) = i.meta.cloud.as_mut() {
                    cl.branch = c.want.clone();
                    cl.since = tip;
                }
                i.add_entry(Entry {
                    kind: EntryKind::Note,
                    text: format!("The cloud session pushed branch {}", c.want),
                    ..Default::default()
                });
            }
            a.changed();
            push_report(hub, a, &format!("in the cloud pushed branch {}", c.want));
            let h2 = hub.clone();
            std::thread::spawn(move || h2.save());
            return;
        }
        "codex" => {
            let tasks = match codex_tasks(hub, &hub.settings().cloud.codex_env, &m.account) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("cloud {}: {e}", m.title);
                    return;
                }
            };
            match tasks.iter().find(|t| t.id == c.id) {
                None => {
                    if c.sent.since() < chrono::Duration::minutes(30) {
                        return;
                    }
                    found = NOT_LISTED.into();
                }
                Some(t) => {
                    if let Some(cl) = a.mu.lock().meta.cloud.as_mut() {
                        cl.status = t.status.clone();
                    }
                    if codex_task_finished(&t.status) {
                        found = t.status.clone();
                    }
                }
            }
        }
        _ => {}
    }
    if found.is_empty() {
        return;
    }
    let what = codex_finished_what(&found);
    {
        let mut i = a.mu.lock();
        if let Some(cl) = i.meta.cloud.as_mut() {
            cl.done = true;
        }
        i.add_entry(Entry { kind: EntryKind::Note, text: format!("The cloud session {what}"), ..Default::default() });
        i.activity.clear();
    }
    a.changed();
    push_report(hub, a, &format!("in the cloud {what}"));
    let h2 = hub.clone();
    std::thread::spawn(move || h2.save());
}

/// Go `Hub.BringBack` (cloud.go).
pub fn bring_back(hub: &Arc<Hub>, a: &Arc<Agent>) -> anyhow::Result<String> {
    let m = a.snapshot().meta;
    let Some(c) = m.cloud.as_ref() else {
        anyhow::bail!("this is not a cloud session");
    };
    if c.kind == "codex" {
        let out = output_local_cmd(HostCmd {
            dir: m.cwd.clone(),
            argv: codex_apply_argv(&hub_bin(hub, "", "codex"), &c.id),
            env: account_env_local(hub, &m.account),
            timeout: Duration::from_secs(300),
            ..Default::default()
        })
        .map_err(|e| anyhow::anyhow!("codex apply: {e}"))?;
        return Ok(format!(
            "Applied the task's diff to {}:\n{}",
            short_path(&m.cwd),
            String::from_utf8_lossy(&out).trim()
        ));
    }
    if c.branch.is_empty() {
        anyhow::bail!("the cloud session has not pushed a branch yet");
    }
    let run_git = |args: &[&str]| -> anyhow::Result<()> {
        let out = Command::new("git")
            .args(args)
            .current_dir(&m.cwd)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()?;
        if !out.status.success() {
            anyhow::bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    };
    let refspec = format!("+refs/heads/{}:refs/remotes/origin/{}", c.branch, c.branch);
    run_git(&["fetch", "--quiet", "origin", &refspec])?;

    let home = worktree_home_local();
    let _ = std::fs::create_dir_all(&home);
    let name = format!("{}-{}", sb_repo::slug(&m.title), &new_id()[..4]);
    let path = format!("{home}/{name}");
    let work_branch = format!("switchboard/{name}");
    let remote_ref = format!("origin/{}", c.branch);
    run_git(&["worktree", "add", "-b", &work_branch, &path, &remote_ref])?;

    let repo = local_ops().root(&m.cwd);
    let b = lifecycle::new_agent(
        hub,
        Meta {
            title: format!("{} (local)", m.title),
            cwd: path.clone(),
            repo,
            account: m.account.clone(),
            goal: m.goal.clone(),
            mode: hub.settings().mode,
            worktree: path,
            work_branch,
            ..Default::default()
        },
    );
    let msg = format!(
        "This worktree holds the branch {} that a Claude Code on the web session pushed ({}). Its task was:\n\n{}\n\nReview where the work stands and carry it on here.",
        c.branch,
        c.url,
        first_user(a)
    );
    let b2 = b.clone();
    std::thread::spawn(move || lifecycle::send(&b2, &msg));
    Ok(format!(
        "Fetched {} and started {} on it in its own worktree.",
        c.branch,
        b.snapshot().meta.title
    ))
}

/// Port of the cloud portion of `tile.go:statusLine` (tested by `cloud_claude_test.go`).
pub fn cloud_status_line(s: &Snapshot) -> String {
    let base = status_text_plain(s);
    if let Some(c) = &s.meta.cloud {
        if c.kind == "codex" {
            if c.done {
                return format!("Finished in {}; bring it back from Commands", cloud_name(&c.kind));
            }
            if !c.status.is_empty() {
                return format!("In {}, {}", cloud_name(&c.kind), c.status);
            }
            return format!("In {}", cloud_name(&c.kind));
        }
        if !c.unread.is_empty() {
            return format!("Cannot read the cloud session: {}", one_line(&c.unread));
        }
        if s.state == State::NeedsYou && !s.pending.is_empty() && s.pending[0].tool.is_empty() {
            let line = format!("Needs you on claude.ai: {}", s.pending[0].summary);
            return line.strip_suffix(": ").unwrap_or(&line).to_string();
        }
        if s.state == State::NeedsYou {
            return format!("{base} on claude.ai");
        }
        if c.status == "archived" {
            return "Archived on claude.ai".into();
        }
        if s.state == State::Done && !c.branch.is_empty() {
            return format!("Pushed {}; bring it back from Commands", c.branch);
        }
    }
    base
}

fn status_text_plain(s: &Snapshot) -> String {
    if s.state == State::NeedsYou && !s.pending.is_empty() {
        let p = &s.pending[0];
        if !p.questions.is_empty() {
            return format!("Asks: {}", one_line(&p.questions[0].question));
        }
        if p.tool == "ExitPlanMode" {
            return "Has a plan for you to review".into();
        }
        return format!("Wants to {}", format!("{} {}", p.tool, p.summary).trim());
    }
    match s.state {
        State::Failed => return one_line(&s.err),
        State::Working | State::Starting => {
            if s.activity.is_empty() {
                return "Starting".into();
            }
            return s.activity.clone();
        }
        _ => {}
    }
    for e in s.entries.iter().rev() {
        if e.kind == EntryKind::Assistant && !e.text.trim().is_empty() {
            return one_line(&e.text);
        }
    }
    if s.state == State::Ended {
        return "Ended. A message picks it up again.".into();
    }
    "Waiting for your first message".into()
}
