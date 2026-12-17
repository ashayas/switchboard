//! Events, badges and filters: how the rest of Switchboard calls into scripts
//! (Go `event`, `touch`, `runBadges`, `badgeOf`, `filterStart`, `filter` and the
//! named filter entry points in scripts.go and scripts_more.go).

use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::{bounded, Sender};
use sb_core::traits::AgentRef;
use sb_core::{PrDraft, Snapshot, State};
use sb_lisp::{pr, type_name, Map, Value};
use serde_json::{Map as JsonMap, Value as Json};

use crate::convert::{kw, map_of, map_str, name_str, strings_to_lisp, to_lisp};
use crate::defs::*;
use crate::env::ScriptEnv;
use crate::filters::filter_merge;
use crate::host::{script_wait_text, ScriptCall, ScriptHost};
use crate::interfaces::TileFlag;
use crate::reg::ScriptReg;
use crate::start::{filter_result, merge_unset, StartReq};
use crate::util::{clip, last_reply, one_line, phase_of, project_of, provider_of, state_keyword, upper_first};

/// Go `a.Meta.ID` (immutable after creation).
pub(crate) fn agent_id(a: &AgentRef) -> String {
    a.mu.lock().meta.id.clone()
}

fn is_dispatcher(sh: &ScriptHost, a: &AgentRef) -> bool {
    sh.inner.hub.dispatcher().map(|d| Arc::ptr_eq(&d, a)).unwrap_or(false)
}

impl ScriptHost {
    // ------------------------------------------------------------ sessions as data

    /// Go `scriptSession`: a session as the map scripts see.
    pub fn script_session(&self, s: &Snapshot) -> Value {
        let hub = &self.inner.hub;
        let m = &s.meta;
        let settings = hub.settings();
        let op = settings.operators.iter().find(|o| o.id == m.operator).map(|o| o.name.clone()).unwrap_or_default();
        let waiting = s.pending.first().map(|p| format!("{} {}", p.tool, p.summary).trim().to_string()).unwrap_or_default();
        let now = sb_core::time::clock::now();
        let quiet = if s.last_at.is_zero() { 0 } else { now.sub(&s.last_at).num_seconds() };
        let elapsed = if matches!(s.state, State::Working | State::Starting | State::NeedsYou) && !s.turn_from.is_zero() {
            now.sub(&s.turn_from).num_seconds()
        } else {
            0
        };
        let st = |x: &String| Value::str(x.as_str());
        Value::map(map_of(vec![
            ("id", st(&m.id)),
            ("title", st(&m.title)),
            ("agent", Value::str(provider_of(m))),
            ("goal", st(&m.goal)),
            ("goal-done", Value::Bool(hub.goal_done(&m.goal))),
            ("folder", st(&m.cwd)),
            ("repo", st(&m.repo)),
            ("branch", st(&s.branch)),
            ("work-branch", st(&m.work_branch)),
            ("worktree", st(&m.worktree)),
            ("state", kw(state_keyword(s.state))),
            ("activity", st(&s.activity)),
            ("cost", Value::Float(s.cost)),
            ("waiting", Value::str(waiting)),
            ("queued", Value::Int(s.queued.len() as i64)),
            ("last-reply", Value::str(one_line(&last_reply(&s.entries)))),
            ("host", st(&m.host)),
            ("account", st(&m.account)),
            ("operator", Value::str(op)),
            ("mode", st(&m.mode)),
            ("model", st(&m.model)),
            ("effort", st(&m.effort)),
            ("parent", st(&m.parent)),
            ("ctx-used", Value::Int(s.ctx_used)),
            ("ctx-window", Value::Int(s.ctx_window)),
            ("subs", Value::Int(s.subs.len() as i64)),
            ("elapsed", Value::Int(elapsed)),
            ("turn-by", st(&m.turn_by)),
            ("unseen", Value::Bool(hub.unseen(s))),
            ("quiet-seconds", Value::Int(quiet)),
            ("phase", kw(&phase_of(s))),
            ("project", Value::str(project_of(m))),
            ("files-changed", Value::Int(m.touched.len() as i64)),
        ]))
    }

    /// Go `sessionArg`.
    pub(crate) fn session_arg(&self, a: Option<&AgentRef>) -> Value {
        match a {
            Some(a) => self.script_session(&a.snapshot()),
            None => Value::Nil,
        }
    }

    /// Go `agentArg`: a session map or id → the session on the wall.
    pub(crate) fn agent_arg(&self, name: &str, v: &Value) -> Result<AgentRef, String> {
        let id = match v {
            Value::Str(s) => s.to_string(),
            Value::Map(m) => map_str(m, "id"),
            _ => String::new(),
        };
        if id.is_empty() {
            return Err(format!("{name} needs a session or its id, got {}", pr(v)));
        }
        self.inner
            .hub
            .agents()
            .into_iter()
            .find(|a| agent_id(a) == id)
            .ok_or_else(|| format!("{name}: no session on the wall has id {id}"))
    }

    // ------------------------------------------------------------ events

    /// Go `event`: run every `sb/on` handler for `name`. `extra` are the event's other keys.
    pub fn event(&self, name: &str, a: Option<&AgentRef>, extra: Vec<(String, Value)>) {
        if !self.running() || a.map(|a| is_dispatcher(self, a)).unwrap_or(false) {
            return;
        }
        let sh = self.clone();
        let name = name.to_string();
        let a = a.cloned();
        self.post(move || {
            let mut by = String::new();
            let mut parent = String::new();
            if let Some(a) = &a {
                if name == "turn-end" {
                    by = sh.inner.mu.lock().caused.remove(&agent_id(a)).unwrap_or_default();
                }
            }
            let Some(env) = sh.env() else {
                return;
            };
            let regs = env.all("on", &name);
            if regs.is_empty() {
                return;
            }
            let mut ev = map_of(vec![("event", kw(&name))]);
            if let Some(a) = &a {
                let snap = a.snapshot();
                parent = snap.meta.parent.clone();
                ev = ev.assoc(kw("session"), sh.script_session(&snap));
            }
            for (k, v) in extra {
                ev = ev.assoc(kw(&k), v);
            }
            let ev = Value::map(ev);
            for r in regs {
                if r.off()
                    || (!by.is_empty() && by == *r.pos.file)
                    || (!parent.is_empty() && parent == crate::util::script_origin(&r.pos.file))
                {
                    continue;
                }
                let res = sh.invoke(&env, &r, BUDGET_HANDLER, ScriptCall { can_wait: true, ..Default::default() }, vec![ev.clone()]);
                sh.hook_failed(&r, res.err().as_deref());
            }
        });
    }

    /// Go `touch`: a session changed; recompute its badges and fire `:state-changed`.
    pub fn touch(&self, a: &AgentRef) {
        if !self.running() {
            return;
        }
        let st = a.mu.lock().state;
        let state_event = |was: State| {
            vec![("from".to_string(), kw(state_keyword(was))), ("to".to_string(), kw(state_keyword(st)))]
        };
        let (fire, kick) = {
            let mut mu = self.inner.mu.lock();
            let was = mu.states.insert(a.uid, st);
            let watch = mu.items.iter().any(|it| it.kind == "on" && it.name == "state-changed");
            let has = mu.items.iter().any(|it| it.kind == "badge");
            let fire = match was {
                Some(was) if watch && was != st => Some(was),
                _ => None,
            };
            if !has {
                (fire, false)
            } else {
                mu.dirty.insert(a.uid, a.clone());
                let kick = !mu.kicked;
                mu.kicked = true;
                (fire, kick)
            }
        };
        if let Some(was) = fire {
            self.event("state-changed", Some(a), state_event(was));
        }
        if kick {
            let weak = self.weak();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(250));
                if let Some(sh) = ScriptHost::from_weak(&weak) {
                    let sh2 = sh.clone();
                    sh.post(move || sh2.run_badges());
                }
            });
        }
    }

    /// Go `runBadges`: recompute the badges of every dirty session.
    pub(crate) fn run_badges(&self) {
        let dirty = {
            let mut mu = self.inner.mu.lock();
            mu.kicked = false;
            std::mem::take(&mut mu.dirty)
        };
        for a in dirty.into_values() {
            let mut flags = Vec::new();
            let m = a.meta();
            for env in self.envs_for(Some(&m)) {
                for r in env.all("badge", "") {
                    if r.off() {
                        continue;
                    }
                    let res = self.badge_of(&env, &r, &a, false);
                    self.hook_failed(&r, res.as_ref().err().map(String::as_str));
                    if let Ok(Some(f)) = res {
                        flags.push(f);
                    }
                }
            }
            let changed = {
                let mut mu = self.inner.mu.lock();
                let old = if flags.is_empty() { mu.badges.remove(&m.id) } else { mu.badges.insert(m.id.clone(), flags.clone()) };
                old.unwrap_or_default() != flags
            };
            if changed {
                for v in self.inner.hub.views() {
                    v.agent_changed(&a);
                }
            }
        }
    }

    /// Go `badgesFor`: a session's script badges.
    pub fn badges_for(&self, a: &AgentRef) -> Vec<TileFlag> {
        let id = agent_id(a);
        self.inner.mu.lock().badges.get(&id).cloned().unwrap_or_default()
    }

    /// Go `badgeOf`: run one badge for one session.
    pub(crate) fn badge_of(&self, env: &Arc<ScriptEnv>, r: &Arc<ScriptReg>, a: &AgentRef, dry: bool) -> Result<Option<TileFlag>, String> {
        let s = self.script_session(&a.snapshot());
        let v = self.invoke(env, r, BUDGET_BADGE, ScriptCall { dry, ..Default::default() }, vec![s])?;
        let mut f = TileFlag { color: "$inkDim".into(), ..Default::default() };
        match &v {
            Value::Nil => return Ok(None),
            Value::Str(s) => f.text = s.to_string(),
            Value::Map(x) => {
                let text = x.get_kw("text").cloned().unwrap_or_default();
                let tone = x.get_kw("tone").cloned().unwrap_or_default();
                let tip = x.get_kw("tip").cloned().unwrap_or_default();
                let s = match &text {
                    Value::Str(s) if !s.trim().is_empty() => s.to_string(),
                    _ => return Err(format!("badge :{} returned a map without :text", r.name)),
                };
                f.text = s;
                f.tip = sb_lisp::str_val(&tip);
                if !tone.is_nil() {
                    match BADGE_TONES.get(name_str(&tone).as_str()) {
                        Some(c) => f.color = c.to_string(),
                        None => {
                            return Err(format!(
                                "badge :{} has :tone {}; use :info, :good, :warn or :bad",
                                r.name,
                                pr(&tone)
                            ))
                        }
                    }
                }
            }
            _ => {
                return Err(format!(
                    "badge :{} returned a {}; return nil, a string or {{:text ... :tone ...}}",
                    r.name,
                    type_name(&v)
                ))
            }
        }
        f.text = clip(one_line(&f.text).trim(), 24);
        if f.tip.is_empty() {
            f.tip = f.text.clone();
        }
        Ok(Some(f))
    }

    // ------------------------------------------------------------ :start-session

    /// Go `runFilter`.
    pub(crate) fn run_filter(&self, env: &Arc<ScriptEnv>, r: &Arc<ScriptReg>, req: &StartReq, dry: bool) -> Result<(StartReq, String), String> {
        let v = self
            .invoke(env, r, BUDGET_FILTER, ScriptCall { dry, ..Default::default() }, vec![Value::map(req.to_map())])
            .map_err(|e| format!("the :start-session filter at {} failed: {e}", r.where_()))?;
        filter_result(req, &v, &r.where_())
    }

    /// Go `filterStart`: run every `:start-session` filter. `(request, refusal)` or an error.
    pub fn filter_start(&self, req: StartReq) -> Result<(StartReq, String), String> {
        if !self.running() {
            return Ok((req, String::new()));
        }
        let sh = self.clone();
        let input = req.clone();
        let res = self.wait_for(move || -> Result<(StartReq, String), String> {
            let mut cur = input.clone();
            for env in sh.start_envs(&input) {
                for r in env.all("before", "start-session") {
                    let (mut out, deny) = sh.run_filter(&env, &r, &cur, false)?;
                    if !deny.is_empty() {
                        return Ok((input.clone(), format!("the :start-session script at {} refused it: {deny}", r.where_())));
                    }
                    if env.repo.is_some() {
                        out = merge_unset(&cur, &out);
                    }
                    cur = out;
                }
            }
            Ok((cur, String::new()))
        });
        match res {
            None => Err(format!("the :start-session filter did not answer within {}", script_wait_text())),
            Some(Err(e)) => Err(e),
            Some(Ok((_, deny))) if !deny.is_empty() => Ok((req, deny)),
            Some(Ok(ok)) => Ok(ok),
        }
    }

    /// Go `barStart`: a session from the new-session bar. Filters only fill what the user left empty.
    pub fn bar_start(&self, req: StartReq) -> Result<StartReq, String> {
        let out = match self.filter_start(req.clone()) {
            Err(e) => {
                self.set_problem(&format!("Your new-session rule failed, so the session started without it. {e}"));
                return Ok(req);
            }
            Ok((_, deny)) if !deny.is_empty() => return Err(format!("{}.", upper_first(&deny))),
            Ok((out, _)) => out,
        };
        let mut blank = req.clone();
        blank.title.clear();
        let mut merged = merge_unset(&blank, &out);
        if merged.title.is_empty() {
            merged.title = req.title.clone();
        }
        Ok(merged)
    }

    /// Go `(*mcpServer).scriptStart`: filter the dispatcher's (or a script's) `start_session` args in place.
    /// `parent` is Go `startParent(ctx)`. `Ok(Some(why))` is the note Go stores with `withScriptWhy`
    /// (the filter failed, so the user must be asked); `Err` means "not started".
    pub fn mcp_start_filter(&self, args: &mut JsonMap<String, Json>, parent: &str) -> Result<Option<String>, String> {
        let str_arg = |k: &str| args.get(k).and_then(Json::as_str).unwrap_or("").trim().to_string();
        let req = StartReq {
            title: str_arg("title"),
            folder: str_arg("folder"),
            host: str_arg("host"),
            account: str_arg("account"),
            goal: str_arg("goal"),
            operator: str_arg("operator"),
            agent: str_arg("agent"),
            prompt: str_arg("prompt"),
            mode: str_arg("permission_mode"),
            by: if parent.is_empty() { "dispatcher".to_string() } else { parent.to_string() },
        };
        let (out, deny) = match self.filter_start(req.clone()) {
            Err(e) => return Ok(Some(format!("{e}, so it did not run"))),
            Ok(x) => x,
        };
        if !deny.is_empty() {
            return Err(format!("not started: {deny}; tell the user"));
        }
        for k in START_WRITABLE {
            let v = out.field(k).cloned().unwrap_or_default();
            if Some(&v) != req.field(k) {
                if v.is_empty() {
                    args.remove(k);
                } else {
                    args.insert(k.to_string(), Json::String(v));
                }
            }
        }
        Ok(None)
    }

    /// Go `startEnvs`: the user's environment, plus repo environments whose repo holds the folder.
    pub(crate) fn start_envs(&self, req: &StartReq) -> Vec<Arc<ScriptEnv>> {
        let mut out = Vec::new();
        if let Some(e) = self.env() {
            out.push(e);
        }
        let on = if req.host == self.inner.hub.here_label() { String::new() } else { req.host.clone() };
        let mut root = String::new();
        for e in self.repo_envs() {
            let Some(repo) = e.repo.clone() else { continue };
            if repo.host != on || e.all("before", "start-session").is_empty() {
                continue;
            }
            if root.is_empty() && !req.folder.is_empty() {
                root = self.inner.hub.repo_root(&on, &req.folder);
            }
            if !root.is_empty() && root == repo.root {
                out.push(e);
            }
        }
        out
    }

    // ------------------------------------------------------------ the other filters

    /// Go `filter`: run every `sb/before :name` that applies to `a`, waiting at most `wait`.
    /// Returns the (possibly changed) map and a refusal ("" for none). A filter that is too
    /// slow is skipped, as in Go.
    pub fn filter(&self, name: &str, a: Option<&AgentRef>, input: Map, wait: Duration) -> (Map, String) {
        if !self.has("before", name) {
            return (input, String::new());
        }
        let (tx, rx) = bounded::<(Map, String)>(1);
        let sh = self.clone();
        let (fname, agent, start) = (name.to_string(), a.cloned(), input.clone());
        let posted = self.post(move || {
            let mut cur = start;
            let envs = match &agent {
                Some(a) => {
                    let m = a.meta();
                    sh.envs_for(Some(&m))
                }
                None => sh.env().into_iter().collect(),
            };
            for env in envs {
                for r in env.all("before", &fname) {
                    if r.off() {
                        continue;
                    }
                    let res = sh
                        .invoke(&env, &r, BUDGET_FILTER, ScriptCall::default(), vec![Value::map(cur.clone())])
                        .and_then(|v| filter_merge(&fname, &cur, &v, &r.where_()));
                    match res {
                        Ok((_, deny)) if !deny.is_empty() => {
                            sh.hook_failed(&r, None);
                            let _ = tx.send((cur, deny));
                            return;
                        }
                        Ok((next, _)) => {
                            cur = next;
                            sh.hook_failed(&r, None);
                        }
                        Err(e) => {
                            log::warn!("scripts: {e}");
                            sh.hook_failed(&r, Some(&e));
                        }
                    }
                }
            }
            let _ = tx.send((cur, String::new()));
        });
        if !posted {
            return (input, String::new());
        }
        match rx.recv_timeout(wait) {
            Ok(out) => out,
            Err(_) => {
                log::warn!("scripts: the :{name} filter did not answer within {}, so it was skipped", crate::util::go_duration(wait));
                (input, String::new())
            }
        }
    }

    /// Go `screenAsk`: a refusal for a permission prompt, or "".
    pub fn screen_ask(&self, a: &AgentRef, p: &sb_core::Pending) -> String {
        if !self.has("before", "permission-request") {
            return String::new();
        }
        let input = map_of(vec![
            ("session", self.session_arg(Some(a))),
            ("tool", Value::str(p.tool.as_str())),
            ("summary", Value::str(p.summary.as_str())),
            ("input", Value::map(crate::convert::json_map_to_lisp(&p.input))),
        ]);
        self.filter("permission-request", Some(a), input, SCRIPT_WAIT).1
    }

    /// Go `reportLine`: `(line, keep)` for a line about to reach the dispatcher.
    pub fn report_line(&self, a: Option<&AgentRef>, line: &str) -> (String, bool) {
        if !self.has("before", "report") {
            return (line.to_string(), true);
        }
        let input = map_of(vec![("session", self.session_arg(a)), ("text", Value::str(line))]);
        let (out, deny) = self.filter("report", a, input, SCRIPT_WAIT);
        if !deny.is_empty() {
            return (String::new(), false);
        }
        (map_str(&out, "text"), true)
    }

    /// Go `notifyFilter`: `(title, body, show)`.
    pub fn notify_filter(&self, event: &str, a: Option<&AgentRef>, title: &str, body: &str) -> (String, String, bool) {
        if !self.has("before", "notify") {
            return (title.to_string(), body.to_string(), true);
        }
        let input = map_of(vec![
            ("session", self.session_arg(a)),
            ("event", kw(event)),
            ("title", Value::str(title)),
            ("body", Value::str(body)),
        ]);
        let (out, deny) = self.filter("notify", a, input, SCRIPT_WAIT);
        if !deny.is_empty() {
            return (String::new(), String::new(), false);
        }
        (map_str(&out, "title"), map_str(&out, "body"), true)
    }

    /// Go `rewrite`: a message on its way to a session, maybe reworded. `from` "" is the user.
    pub fn rewrite(&self, a: Option<&AgentRef>, text: &str, from: &str) -> String {
        if !self.has("before", "send-message") {
            return text.to_string();
        }
        let who = if from.is_empty() { "user" } else { from };
        let input = map_of(vec![("session", self.session_arg(a)), ("from", kw(who)), ("text", Value::str(text))]);
        let (out, _) = self.filter("send-message", a, input, SCRIPT_WAIT);
        let t = map_str(&out, "text").trim().to_string();
        if t.is_empty() || t.starts_with("[switchboard]") {
            return text.to_string();
        }
        t
    }

    /// Go `prDraft`: the commit message and pull request text, maybe changed.
    pub fn pr_draft(&self, a: Option<&AgentRef>, d: PrDraft) -> PrDraft {
        if !self.has("before", "pr-draft") {
            return d;
        }
        let input = map_of(vec![
            ("session", self.session_arg(a)),
            ("title", Value::str(d.title.as_str())),
            ("body", Value::str(d.body.as_str())),
            ("commit", Value::str(d.commit.as_str())),
        ]);
        let (out, _) = self.filter("pr-draft", a, input, SCRIPT_WAIT);
        PrDraft { commit: map_str(&out, "commit"), title: map_str(&out, "title"), body: map_str(&out, "body") }
    }

    /// Go `finishCheck`: an error when a script stops this finish step.
    pub fn finish_check(&self, a: Option<&AgentRef>, step: &str, files: &[String]) -> Result<(), String> {
        if !self.has("before", "finish") {
            return Ok(());
        }
        let input = map_of(vec![("session", self.session_arg(a)), ("step", kw(step)), ("files", strings_to_lisp(files))]);
        let (_, deny) = self.filter("finish", a, input, SCRIPT_WAIT);
        if !deny.is_empty() {
            return Err(format!("Your script stopped this: {deny}"));
        }
        Ok(())
    }

    /// Go `pickSprite`: a busy animation from `pool`, maybe chosen by a script.
    pub fn pick_sprite(&self, a: Option<&AgentRef>, name: &str, pool: &[String]) -> String {
        let Some(a) = a else {
            return name.to_string();
        };
        if !self.has("before", "pick-sprite") {
            return name.to_string();
        }
        let input = map_of(vec![("session", self.session_arg(Some(a))), ("sprite", Value::str(name)), ("sprites", strings_to_lisp(pool))]);
        let (out, _) = self.filter("pick-sprite", Some(a), input, FILTER_UI_WAIT);
        let s = map_str(&out, "sprite");
        if pool.contains(&s) {
            return s;
        }
        name.to_string()
    }

    // ------------------------------------------------------------ waiting for turns

    /// Go `addWaiter`.
    pub(crate) fn add_waiter(&self, a: &AgentRef, ch: Sender<()>) {
        self.inner.mu.lock().waiters.entry(a.uid).or_default().push(ch);
    }

    /// Go `dropWaiter`.
    pub(crate) fn drop_waiter(&self, a: &AgentRef, ch: &Sender<()>) {
        let mut mu = self.inner.mu.lock();
        if let Some(list) = mu.waiters.get_mut(&a.uid) {
            if let Some(i) = list.iter().position(|c| c.same_channel(ch)) {
                list.remove(i);
            }
            if list.is_empty() {
                mu.waiters.remove(&a.uid);
            }
        }
    }

    /// Go `turnEnded`: wake every `sb/await` waiting on this session.
    pub fn turn_ended(&self, a: &AgentRef) {
        let list = self.inner.mu.lock().waiters.remove(&a.uid).unwrap_or_default();
        for ch in list {
            let _ = ch.try_send(());
        }
    }

    // ------------------------------------------------------------ sb/start!

    /// Go `startArgs`: an `sb/start!` map as `start_session` arguments.
    pub fn start_args(m: &Map) -> Result<JsonMap<String, Json>, String> {
        let keys = [
            ("title", "title"),
            ("folder", "folder"),
            ("prompt", "prompt"),
            ("goal", "goal"),
            ("operator", "operator"),
            ("host", "host"),
            ("account", "account"),
            ("agent", "agent"),
            ("mode", "permission_mode"),
            ("model", "model"),
            ("effort", "effort"),
            ("base", "base"),
        ];
        let mut args = JsonMap::new();
        for (k, v) in m.iter() {
            let kwd = match k {
                Value::Keyword(n) => Some(n.as_str().to_string()),
                _ => None,
            };
            if kwd.as_deref() == Some("worktree") {
                let Value::Bool(b) = v else {
                    return Err("sb/start! :worktree is true or false".to_string());
                };
                args.insert("worktree".into(), Json::Bool(*b));
                continue;
            }
            let arg = kwd.as_deref().and_then(|n| keys.iter().find(|(k, _)| *k == n).map(|(_, a)| *a));
            let (Some(name), Some(arg)) = (kwd, arg) else {
                return Err(format!(
                    "sb/start! does not take {}; it takes :title :folder :prompt :goal :operator :host :account :agent :mode :model :effort :base :worktree",
                    pr(k)
                ));
            };
            let s = match v {
                Value::Nil => continue,
                Value::Str(s) => s.to_string(),
                Value::Keyword(k) => k.as_str().to_string(),
                _ => return Err(format!("sb/start! :{name} must be a string")),
            };
            args.insert(arg.to_string(), Json::String(s));
        }
        for k in ["title", "folder", "prompt"] {
            if args.get(k).and_then(Json::as_str).unwrap_or("").trim().is_empty() {
                return Err(format!("sb/start! needs :{k}"));
            }
        }
        if args.get("prompt").and_then(Json::as_str).unwrap_or("").trim().starts_with("[switchboard]") {
            return Err("sb/start! cannot send a prompt that starts with [switchboard]".to_string());
        }
        Ok(args)
    }

    /// Go `startSession`: start a session in the background; the handle is what `sb/await` waits on.
    pub(crate) fn start_session(&self, args: JsonMap<String, Json>, origin: &str) -> Arc<crate::convert::StartHandle> {
        let (done_tx, done_rx) = bounded::<()>(0);
        let (turn_tx, turn_rx) = bounded::<()>(1);
        let hd = Arc::new(crate::convert::StartHandle {
            origin: origin.to_string(),
            done: done_rx,
            turn: turn_rx,
            turn_tx,
            agent: parking_lot::Mutex::new(None),
            err: parking_lot::Mutex::new(None),
        });
        let (sh, hd2, origin) = (self.clone(), hd.clone(), origin.to_string());
        std::thread::spawn(move || {
            let _done = done_tx;
            let title = match args.get("title") {
                Some(Json::String(s)) => s.clone(),
                Some(v) => v.to_string(),
                None => "<nil>".to_string(),
            };
            let on_agent = |a: &AgentRef| {
                *hd2.agent.lock() = Some(a.clone());
                sh.add_waiter(a, hd2.turn_tx.clone());
            };
            if let Err(e) = sh.inner.hub.start_session(args, &origin, &on_agent) {
                *hd2.err.lock() = Some(e.clone());
                log::warn!("scripts: {origin} could not start {title}: {e}");
                if let Some(v) = sh.inner.hub.main_view() {
                    let who = origin.strip_prefix("script:").unwrap_or(&origin);
                    v.toast(&format!("Your script {who} could not start {title}: {e}"));
                }
            }
        });
        hd
    }
}

/// Go `awaitTimeout`: `{:timeout seconds}`, default an hour, at most four.
pub(crate) fn await_timeout(opts: Option<&Value>) -> Result<Duration, String> {
    let Some(opts) = opts.filter(|o| !o.is_nil()) else {
        return Ok(AWAIT_DEFAULT);
    };
    let Some(m) = opts.as_map() else {
        return Err("sb/await takes {:timeout seconds} as its options".to_string());
    };
    let secs = match m.get_kw("timeout") {
        None | Some(Value::Nil) => return Ok(AWAIT_DEFAULT),
        Some(Value::Int(i)) => *i as f64,
        Some(Value::Float(f)) => *f,
        Some(_) => return Err(":timeout is a number of seconds".to_string()),
    };
    let d = if secs <= 0.0 || secs.is_nan() { Duration::ZERO } else { Duration::try_from_secs_f64(secs).unwrap_or(AWAIT_MAX) };
    Ok(d.min(AWAIT_MAX))
}

/// Go `awaitChan`: a signal, a closed channel, or a timeout.
pub(crate) fn await_chan(rx: &crossbeam_channel::Receiver<()>, d: Duration) -> Result<(), String> {
    match rx.recv_timeout(d) {
        Ok(()) | Err(crossbeam_channel::RecvTimeoutError::Disconnected) => Ok(()),
        Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
            Err(format!("sb/await timed out after {}", crate::util::go_duration(d)))
        }
    }
}

/// Go `toLisp(p.Input)` and friends for callers that hold JSON.
pub fn json_to_lisp(v: &Json) -> Value {
    to_lisp(v)
}
