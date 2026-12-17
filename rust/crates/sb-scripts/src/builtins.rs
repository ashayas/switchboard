//! Every `sb/` function (Go `install`, `installWork`, `installMore`,
//! `installSlots`, `installRead` and `restrictRepo`).

use std::sync::{Arc, Weak};
use std::time::Duration;

use chrono::Timelike;
use crossbeam_channel::bounded;
use sb_lisp::{equal, pr, str_val, type_name, Error, Interp, Map, Value};

use crate::convert::{denial, kw, map_of, map_str, name_str, native_start, to_go, StartHandle};
use crate::defs::*;
use crate::env::ScriptEnv;
use crate::hooks::{agent_id, await_chan, await_timeout};
use crate::host::{Inner, ScriptCall, ScriptHost};
use crate::keys::script_combo;
use crate::reg::ScriptReg;
use crate::util::{allow_rate, clip, go_duration, one_line, parse_go_duration, script_origin, slash_base};

type R = Result<Value, Error>;

#[derive(Clone)]
struct Ctx {
    sh: Weak<Inner>,
    env: Weak<ScriptEnv>,
}

fn def<F>(interp: &mut Interp, ctx: &Ctx, name: &'static str, f: F)
where
    F: Fn(&ScriptHost, &Arc<ScriptEnv>, &mut Interp, &[Value]) -> R + Send + Sync + 'static,
{
    let ctx = ctx.clone();
    interp.def_fn(name, move |interp, a| {
        let (Some(sh), Some(env)) = (ScriptHost::from_weak(&ctx.sh), ctx.env.upgrade()) else {
            return Err(Error::msg("the scripts were unloaded"));
        };
        f(&sh, &env, interp, a)
    });
}

fn err<T>(s: impl Into<String>) -> Result<T, Error> {
    Err(Error::msg(s))
}

/// Go `nargs`.
pub(crate) fn nargs(name: &str, a: &[Value], lo: usize, hi: usize) -> Result<(), Error> {
    if a.len() < lo || a.len() > hi {
        if lo == hi {
            return err(format!("{name} takes {lo} arguments, got {}", a.len()));
        }
        return err(format!("{name} takes {lo} to {hi} arguments, got {}", a.len()));
    }
    Ok(())
}

/// Go `keywordArg`.
fn keyword_arg(name: &str, v: &Value) -> Result<String, Error> {
    match v {
        Value::Keyword(k) => Ok(k.as_str().to_string()),
        Value::Str(s) => Ok(s.to_string()),
        _ => err(format!("{name} needs a keyword, got a {}", type_name(v))),
    }
}

fn scoped(env: &ScriptEnv, a: &sb_core::traits::AgentRef) -> bool {
    env.repo.as_ref().map(|r| r.owns(&a.meta())).unwrap_or(true)
}

fn by_script(sh: &ScriptHost) -> (String, String) {
    let origin = script_origin(&sh.call().map(|c| c.file).unwrap_or_default());
    let by = origin.strip_prefix("script:").unwrap_or(&origin).to_string();
    (origin, by)
}

impl ScriptHost {
    /// Go `register`: only while the scripts load, at the top level of a file.
    pub(crate) fn register(
        &self,
        env: &Arc<ScriptEnv>,
        interp: &Interp,
        kind: &str,
        name: &str,
        label: &str,
        fun: &Value,
        args: Vec<String>,
    ) -> Result<(), String> {
        let loading = self.inner.run.lock().loading.clone();
        if !loading.map(|l| Arc::ptr_eq(&l, env)).unwrap_or(false) {
            let f = match kind {
                "command" => "defcommand",
                "key" => "bind",
                "badge" => "badge",
                "on" => "on",
                "before" => "before",
                _ => "",
            };
            return Err(format!("sb/{f} works only while the scripts load, at the top level of a file"));
        }
        if !fun.is_fn() {
            return Err(format!("expected a function, got a {}", type_name(fun)));
        }
        let mut name = name.to_string();
        if let Some(repo) = &env.repo {
            if kind == "command" {
                name = format!("{}/{name}", repo.name);
            } else if kind == "before" && !REPO_FILTERS.contains(&name.as_str()) {
                return Err(format!(
                    "a repo script cannot use sb/before :{name}; it can use :permission-request, :finish, :pr-draft and :start-session"
                ));
            } else if kind != "badge" && kind != "before" {
                return Err("a repo script cannot register this; only your own init.clj can".to_string());
            }
        }
        if kind != "on" && kind != "before" {
            if let Some(old) = env.find(kind, &name) {
                return Err(format!("{} is already defined at {}", old.describe(), old.where_()));
            }
        }
        let mut r = ScriptReg::new(kind, &name, label, fun.clone(), interp.call_pos());
        r.args = args;
        env.push(r);
        Ok(())
    }

    /// Go `actNow`: acting is allowed (not a load or a dry run).
    fn act_now(&self) -> bool {
        self.call().map(|c| !c.dry).unwrap_or(false)
    }
}

/// Go `install`: every `sb/` function, bound to this host and environment.
pub(crate) fn install(sh: &ScriptHost, env: &Arc<ScriptEnv>, interp: &mut Interp) {
    let ctx = Ctx { sh: sh.weak(), env: Arc::downgrade(env) };
    install_core(interp, &ctx);
    install_work(interp, &ctx);
    install_more(interp, &ctx);
    install_slots(interp, &ctx);
    install_read(interp, &ctx);
}

fn install_core(interp: &mut Interp, ctx: &Ctx) {
    def(interp, ctx, "sb/sessions", |sh, env, interp, a| {
        nargs("sb/sessions", a, 0, 1)?;
        let mut want: Option<Arc<Map>> = None;
        if a.len() == 1 && !a[0].is_nil() {
            match a[0].as_map() {
                Some(m) => want = Some(m.clone()),
                None => return err("sb/sessions takes a map of fields to match"),
            }
        }
        let mut out = Vec::new();
        for ag in sh.hub().agents() {
            if !scoped(env, &ag) {
                continue;
            }
            let s = sh.script_session(&ag.snapshot());
            let keep = match (&want, s.as_map()) {
                (Some(w), Some(m)) => w.iter().all(|(k, v)| equal(v, m.get(k).unwrap_or(&Value::Nil))),
                _ => true,
            };
            if keep {
                out.push(s);
            }
        }
        let n = out.len() as i64;
        interp.charge(n * 20)?;
        Ok(Value::vector(out))
    });
    def(interp, ctx, "sb/session", |sh, env, _, a| {
        nargs("sb/session", a, 1, 1)?;
        match sh.agent_arg("sb/session", &a[0]) {
            Ok(ag) if scoped(env, &ag) => Ok(sh.script_session(&ag.snapshot())),
            _ => Ok(Value::Nil),
        }
    });
    def(interp, ctx, "sb/goals", |sh, _, _, a| {
        nargs("sb/goals", a, 0, 0)?;
        let mut by: std::collections::BTreeMap<String, Vec<Value>> = Default::default();
        for ag in sh.hub().agents() {
            let s = ag.snapshot();
            if !s.meta.goal.is_empty() {
                let g = s.meta.goal.clone();
                by.entry(g).or_default().push(sh.script_session(&s));
            }
        }
        let mut out = Vec::new();
        for (n, sessions) in by {
            let spent: f64 = sessions
                .iter()
                .map(|s| match s.as_map().and_then(|m| m.get_kw("cost").cloned()) {
                    Some(Value::Float(f)) => f,
                    _ => 0.0,
                })
                .sum();
            out.push(Value::map(map_of(vec![
                ("name", Value::str(n.as_str())),
                ("done", Value::Bool(sh.hub().goal_done(&n))),
                ("spent", Value::Float(spent)),
                ("sessions", Value::vector(sessions)),
            ])));
        }
        Ok(Value::vector(out))
    });
    def(interp, ctx, "sb/target", |sh, env, _, a| {
        nargs("sb/target", a, 0, 0)?;
        if sh.dry() {
            return Ok(Value::Nil);
        }
        let Some(ag) = sh.target() else {
            return Ok(Value::Nil);
        };
        let disp = sh.hub().dispatcher().map(|d| Arc::ptr_eq(&d, &ag)).unwrap_or(false);
        if disp || !scoped(env, &ag) {
            return Ok(Value::Nil);
        }
        Ok(sh.script_session(&ag.snapshot()))
    });
    def(interp, ctx, "sb/defcommand", |sh, env, interp, a| {
        nargs("sb/defcommand", a, 2, 3)?;
        let name = match &a[0] {
            Value::Str(s) if COMMAND_NAME.is_match(s) && &**s != "cleanup" => s.to_string(),
            _ => {
                return err(format!(
                    "sb/defcommand needs a name of lowercase letters, digits and dashes, not {}",
                    pr(&a[0])
                ))
            }
        };
        let mut doc = String::new();
        let mut args = Vec::new();
        if a.len() == 3 {
            let Some(opts) = a[1].as_map() else {
                return err("sb/defcommand takes a name, an optional {:doc \"...\" :args [:a :b]} map and a function");
            };
            doc = str_val(opts.get_kw("doc").unwrap_or(&Value::Nil));
            if let Some(v) = opts.get_kw("args").filter(|v| !v.is_nil()) {
                let list = match v.as_vector() {
                    Some(l) if !l.is_empty() && l.len() <= 5 => l.clone(),
                    _ => return err("sb/defcommand :args takes a vector of one to five keywords"),
                };
                args = list.iter().map(name_str).collect();
            }
        }
        sh.register(env, interp, "command", &name, &doc, &a[a.len() - 1], args)?;
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/bind", |sh, env, interp, a| {
        nargs("sb/bind", a, 3, 3)?;
        let (Value::Str(spec), Value::Str(label)) = (&a[0], &a[1]) else {
            return err("sb/bind takes a key such as \"mod+shift+a\", a label and a function");
        };
        if label.trim().is_empty() {
            return err("sb/bind takes a key such as \"mod+shift+a\", a label and a function");
        }
        let combo = script_combo(spec)?;
        sh.register(env, interp, "key", &combo, label, &a[2], vec![])?;
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/badge", |sh, env, interp, a| {
        nargs("sb/badge", a, 2, 2)?;
        let name = keyword_arg("sb/badge", &a[0])?;
        sh.register(env, interp, "badge", &name, "", &a[1], vec![])?;
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/on", |sh, env, interp, a| {
        nargs("sb/on", a, 2, 2)?;
        let name = keyword_arg("sb/on", &a[0])?;
        if !SCRIPT_EVENTS.contains_key(name.as_str()) {
            return err(format!("sb/on has no event :{name}; the events are {}", keyword_list(&SCRIPT_EVENTS)));
        }
        sh.register(env, interp, "on", &name, "", &a[1], vec![])?;
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/before", |sh, env, interp, a| {
        nargs("sb/before", a, 2, 2)?;
        let name = keyword_arg("sb/before", &a[0])?;
        if !SCRIPT_FILTERS.contains_key(name.as_str()) {
            return err(format!("sb/before has no filter :{name}; the filters are {}", keyword_list(&SCRIPT_FILTERS)));
        }
        sh.register(env, interp, "before", &name, "", &a[1], vec![])?;
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/deny", |_, _, _, a| {
        nargs("sb/deny", a, 0, 1)?;
        let mut why = "no reason given".to_string();
        if a.len() == 1 && !str_val(&a[0]).is_empty() {
            why = str_val(&a[0]);
        }
        Ok(denial(&clip(&one_line(&why), 300)))
    });
    def(interp, ctx, "sb/act", |sh, _, _, a| {
        nargs("sb/act", a, 1, 2)?;
        let name = keyword_arg("sb/act", &a[0])?.replace('-', "_");
        let Some(kind) = sb_uiscript::ACTIONS.get(name.as_str()).copied() else {
            return err(format!("sb/act has no action :{name}"));
        };
        if (name == "allow" || name == "always") && !sh.call().map(|c| c.gesture).unwrap_or(false) {
            return err(format!(
                "sb/act :{name} works only from a key or a command you run; a script cannot allow a prompt on its own"
            ));
        }
        let mut act = sb_uiscript::Action { action: name.clone(), ..Default::default() };
        if kind == sb_uiscript::ARG_SESSION {
            if a.len() < 2 {
                return err(format!("sb/act :{name} needs a session"));
            }
            let ag = sh.agent_arg("sb/act", &a[1])?;
            act.session = agent_id(&ag);
        } else if kind == sb_uiscript::ARG_GOAL {
            if a.len() < 2 {
                return err(format!("sb/act :{name} needs a goal name"));
            }
            act.goal = str_val(&a[1]);
        }
        if sh.dry() {
            return Ok(Value::Nil);
        }
        if let Some(v) = sh.act_view() {
            v.ui_do(act);
        }
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/toast!", |sh, _, _, a| {
        nargs("sb/toast!", a, 1, 1)?;
        let text = clip(str_val(&a[0]).trim(), 400);
        if text.is_empty() || sh.dry() {
            return Ok(Value::Nil);
        }
        if let Some(v) = sh.act_view() {
            v.toast(&text);
        }
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/notify!", |sh, _, _, a| {
        nargs("sb/notify!", a, 1, 2)?;
        let (mut title, mut body) = ("Switchboard".to_string(), str_val(&a[0]));
        if a.len() == 2 {
            title = str_val(&a[0]);
            body = str_val(&a[1]);
        } else if let Some(m) = a[0].as_map() {
            for k in m.keys() {
                let n = name_str(k);
                if n != "title" && n != "body" {
                    return err(format!(
                        "sb/notify! takes {{:title ... :body ...}}; a notification cannot open a session, so :{n} is not supported"
                    ));
                }
            }
            title = map_str(m, "title");
            body = map_str(m, "body");
        }
        if sh.dry() {
            return Ok(Value::Nil);
        }
        if !allow_rate(&mut sh.inner.mu.lock().notes, 6, Duration::from_secs(60)) {
            return err("sb/notify! is limited to 6 a minute");
        }
        let hub = sh.hub().clone();
        let (t, b) = (clip(&one_line(&title), 80), clip(&one_line(&body), 240));
        std::thread::spawn(move || hub.post_os(&t, &b));
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/send!", |sh, _, _, a| {
        nargs("sb/send!", a, 2, 2)?;
        let ag = sh.agent_arg("sb/send!", &a[0])?;
        let text = str_val(&a[1]).trim().to_string();
        if text.is_empty() {
            return err("sb/send! needs text");
        }
        if text.starts_with("[switchboard]") {
            return err("sb/send! cannot send a message that starts with [switchboard]");
        }
        if text.len() > 20000 {
            return err(format!("sb/send! text is {} bytes; the limit is 20000", text.len()));
        }
        if sh.dry() {
            return Ok(Value::Nil);
        }
        let file = sh.call().map(|c| c.file).unwrap_or_default();
        let ok = {
            let mut mu = sh.inner.mu.lock();
            let ok = allow_rate(&mut mu.sends, 10, Duration::from_secs(60));
            if ok {
                mu.caused.insert(agent_id(&ag), file.clone());
            }
            ok
        };
        if !ok {
            return err("sb/send! is limited to 10 messages a minute");
        }
        let origin = script_origin(&file);
        let hub = sh.hub().clone();
        std::thread::spawn(move || {
            hub.send_from(&ag, &text, &origin);
            let who = origin.strip_prefix("script:").unwrap_or(&origin);
            hub.report(&ag, &format!("got a message from the user's script {who}"));
        });
        Ok(Value::Nil)
    });
    let log_line = |_: &ScriptHost, _: &Arc<ScriptEnv>, interp: &mut Interp, a: &[Value]| -> R {
        let parts: Vec<String> = a.iter().map(str_val).collect();
        log::info!("script {}: {}", interp.call_pos(), clip(&parts.join(" "), 2000));
        Ok(Value::Nil)
    };
    def(interp, ctx, "sb/log", log_line);
    def(interp, ctx, "println", log_line);
}

fn install_work(interp: &mut Interp, ctx: &Ctx) {
    def(interp, ctx, "sb/start!", |sh, _, _, a| {
        nargs("sb/start!", a, 1, 1)?;
        let Some(m) = a[0].as_map() else {
            return err("sb/start! takes a map such as {:title ... :folder ... :prompt ...}");
        };
        let args = ScriptHost::start_args(m)?;
        let call = sh.call();
        if !call.as_ref().map(|c| c.can_wait).unwrap_or(false) {
            if sh.dry() {
                return Ok(Value::Nil);
            }
            return err("sb/start! works only in event handlers, commands, keys and timers");
        }
        if !allow_rate(&mut sh.inner.mu.lock().starts, 6, Duration::from_secs(600)) {
            return err("sb/start! is limited to 6 sessions in 10 minutes");
        }
        let file = call.map(|c| c.file).unwrap_or_default();
        Ok(native_start(sh.start_session(args, &script_origin(&file))))
    });
    def(interp, ctx, "sb/await", |sh, env, interp, a| {
        nargs("sb/await", a, 1, 2)?;
        let d = await_timeout(a.get(1))?;
        if sh.dry() {
            return Ok(Value::Nil);
        }
        let ag = if let Some(hd) = a[0].as_native::<StartHandle>() {
            sh.park(env, interp, || {
                await_chan(&hd.done, d)?;
                if let Some(e) = hd.err.lock().clone() {
                    return Err(e);
                }
                await_chan(&hd.turn, d)
            })?;
            match hd.agent.lock().clone() {
                Some(ag) => ag,
                None => return err("sb/await: the session did not start"),
            }
        } else if a[0].is_nil() {
            return err("sb/await needs what sb/start! returned, or a session");
        } else {
            let ag = sh.agent_arg("sb/await", &a[0])?;
            let (tx, rx) = bounded::<()>(1);
            sh.add_waiter(&ag, tx.clone());
            let res = sh.park(env, interp, || await_chan(&rx, d));
            sh.drop_waiter(&ag, &tx);
            res?;
            ag
        };
        Ok(sh.script_session(&ag.snapshot()))
    });
    def(interp, ctx, "sb/get", |sh, _, _, a| {
        nargs("sb/get", a, 1, 2)?;
        if let Some(v) = sh.store_get(&sh.call_file(), &a[0]) {
            return Ok(v);
        }
        Ok(a.get(1).cloned().unwrap_or(Value::Nil))
    });
    def(interp, ctx, "sb/put!", |sh, _, _, a| {
        nargs("sb/put!", a, 2, 2)?;
        if sh.dry() {
            return Ok(a[1].clone());
        }
        sh.store_put(&sh.call_file(), &a[0], &a[1])?;
        Ok(a[1].clone())
    });
    def(interp, ctx, "sb/once", |sh, _, _, a| {
        nargs("sb/once", a, 1, 1)?;
        let key = Value::vector(vec![kw("once"), a[0].clone()]);
        if sh.store_get(&sh.call_file(), &key).is_some() {
            return Ok(Value::Bool(false));
        }
        if sh.dry() {
            return Ok(Value::Bool(true));
        }
        sh.store_put(&sh.call_file(), &key, &Value::Bool(true))?;
        Ok(Value::Bool(true))
    });
}

impl ScriptHost {
    fn with_store<T>(&self, f: impl FnOnce(&mut crate::store::ScriptStore) -> T) -> Option<T> {
        let dir = self.inner.dir.clone()?;
        let mut run = self.inner.run.lock();
        let store = run.store.get_or_insert_with(|| crate::store::ScriptStore::new(&dir));
        Some(f(store))
    }

    /// Go `storeGet`.
    pub(crate) fn store_get(&self, file: &str, k: &Value) -> Option<Value> {
        self.with_store(|s| s.get(file, k)).flatten()
    }

    /// Go `storePut`.
    pub(crate) fn store_put(&self, file: &str, k: &Value, v: &Value) -> Result<(), String> {
        self.with_store(|s| s.put(file, k, v)).unwrap_or(Ok(()))
    }
}

/// Go `scriptDuration`.
fn script_duration(name: &str, v: &Value, least: Duration, most: Duration) -> Result<Duration, Error> {
    let Value::Str(s) = v else {
        return err(format!("{name} takes a duration such as \"30s\", \"5m\" or \"1h\""));
    };
    let Ok(n) = parse_go_duration(s.trim()) else {
        return err(format!("{name}: bad duration {}; use 30s, 5m or 1h", sb_lisp::go_quote(s)));
    };
    if n < least.as_nanos() as i64 || n > most.as_nanos() as i64 {
        return err(format!("{name} takes a duration from {} to {}", go_duration(least), go_duration(most)));
    }
    Ok(Duration::from_nanos(n as u64))
}

fn install_more(interp: &mut Interp, ctx: &Ctx) {
    def(interp, ctx, "sb/every", |sh, env, interp, a| {
        nargs("sb/every", a, 2, 2)?;
        let d = script_duration("sb/every", &a[0], EVERY_MIN, AFTER_MAX)?;
        sh.register(env, interp, "every", &go_duration(d), "", &a[1], vec![])?;
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/after", |sh, env, interp, a| {
        nargs("sb/after", a, 2, 2)?;
        let d = script_duration("sb/after", &a[0], Duration::from_secs(1), AFTER_MAX)?;
        if !a[1].is_fn() {
            return err("sb/after takes a duration and a function");
        }
        if sh.dry() && sh.inner.run.lock().loading.is_none() {
            return Ok(Value::Nil);
        }
        {
            let _mu = sh.inner.mu.lock();
            let n = env.afters.load(std::sync::atomic::Ordering::SeqCst);
            if n >= AFTER_PENDING {
                return err(format!("{n} sb/after timers are already waiting; the limit is {AFTER_PENDING}"));
            }
            env.afters.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        let r = Arc::new(ScriptReg::new("after", &go_duration(d), "", a[1].clone(), interp.call_pos()));
        let (weak, env_w) = (sh.weak(), Arc::downgrade(env));
        std::thread::spawn(move || {
            std::thread::sleep(d);
            let (Some(sh), Some(env)) = (ScriptHost::from_weak(&weak), env_w.upgrade()) else {
                return;
            };
            {
                let _mu = sh.inner.mu.lock();
                env.afters.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }
            let sh2 = sh.clone();
            sh.post(move || {
                if !sh2.env().map(|e| Arc::ptr_eq(&e, &env)).unwrap_or(false) {
                    return;
                }
                let _ = sh2.invoke(&env, &r, BUDGET_HANDLER, ScriptCall { can_wait: true, ..Default::default() }, vec![]);
            });
        });
        Ok(Value::Nil)
    });
    fn session(sh: &ScriptHost, name: &str, a: &[Value], n: usize) -> Result<sb_core::traits::AgentRef, Error> {
        nargs(name, a, n, n)?;
        Ok(sh.agent_arg(name, &a[0])?)
    }
    def(interp, ctx, "sb/stop!", |sh, _, _, a| {
        let ag = session(sh, "sb/stop!", a, 1)?;
        if !sh.act_now() {
            return Ok(Value::Nil);
        }
        sh.hub().reachable(&ag)?;
        let (_, by) = by_script(sh);
        let hub = sh.hub().clone();
        std::thread::spawn(move || {
            hub.stop(&ag);
            hub.report(&ag, &format!("was stopped by the user's script {by}"));
        });
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/interrupt!", |sh, _, _, a| {
        let ag = session(sh, "sb/interrupt!", a, 1)?;
        if !sh.act_now() {
            return Ok(Value::Nil);
        }
        let (_, by) = by_script(sh);
        let hub = sh.hub().clone();
        std::thread::spawn(move || {
            hub.interrupt(&ag);
            hub.report(&ag, &format!("was interrupted by the user's script {by}"));
        });
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/rename!", |sh, _, _, a| {
        let ag = session(sh, "sb/rename!", a, 2)?;
        let title = clip(&one_line(str_val(&a[1]).trim()), 120);
        if title.is_empty() {
            return err("sb/rename! needs a title");
        }
        if !sh.act_now() {
            return Ok(Value::Nil);
        }
        let (_, by) = by_script(sh);
        let hub = sh.hub().clone();
        std::thread::spawn(move || {
            hub.rename(&ag, &title);
            hub.report(&ag, &format!("was renamed by the user's script {by}"));
        });
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/archive!", |sh, _, _, a| {
        let ag = session(sh, "sb/archive!", a, 1)?;
        if ag.mu.lock().state != sb_core::State::Ended && !sh.hub().reflecting(&ag) {
            return err("sb/archive! needs an ended session; stop it first");
        }
        if !sh.act_now() {
            return Ok(Value::Nil);
        }
        let (_, by) = by_script(sh);
        let hub = sh.hub().clone();
        std::thread::spawn(move || {
            hub.report(&ag, &format!("was archived by the user's script {by}"));
            hub.archive(&ag);
        });
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/set-goal-done!", |sh, _, _, a| {
        nargs("sb/set-goal-done!", a, 1, 2)?;
        let goal = str_val(&a[0]);
        let done = a.len() == 1 || a[1].truthy();
        let any = !goal.is_empty() && sh.hub().agents().iter().any(|ag| ag.meta().goal == goal);
        if !any {
            return err(format!("sb/set-goal-done!: no goal named {}", sb_lisp::go_quote(&goal)));
        }
        if !sh.act_now() {
            return Ok(Value::Nil);
        }
        let hub = sh.hub().clone();
        std::thread::spawn(move || hub.set_goal_done(&goal, done, false));
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/tell-dispatcher!", |sh, _, _, a| {
        nargs("sb/tell-dispatcher!", a, 1, 1)?;
        let text = str_val(&a[0]).trim().to_string();
        if text.is_empty() || text.len() > 20000 {
            return err("sb/tell-dispatcher! needs text of at most 20000 bytes");
        }
        if !sh.act_now() {
            return Ok(Value::Nil);
        }
        if !allow_rate(&mut sh.inner.mu.lock().sends, 10, Duration::from_secs(60)) {
            return err("sb/tell-dispatcher! shares the limit of 10 messages a minute with sb/send!");
        }
        let (origin, by) = by_script(sh);
        let hub = sh.hub().clone();
        std::thread::spawn(move || {
            if let Some(d) = hub.dispatcher() {
                hub.send_from(&d, &format!("From the user's script {by}: {text}"), &origin);
            }
        });
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/set-theme!", |sh, _, _, a| {
        nargs("sb/set-theme!", a, 1, 1)?;
        let name = str_val(&a[0]);
        let names = sh.hub().theme_names();
        if !names.contains(&name) {
            return err(format!(
                "sb/set-theme!: no theme named {}; the themes are {}",
                sb_lisp::go_quote(&name),
                names.join(", ")
            ));
        }
        if !sh.act_now() || sh.hub().settings().theme == name {
            return Ok(Value::Nil);
        }
        let hub = sh.hub().clone();
        std::thread::spawn(move || hub.update_settings(Box::new(move |s| s.theme = name)));
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/use-ui!", |sh, _, _, a| {
        nargs("sb/use-ui!", a, 1, 1)?;
        let mut name = str_val(&a[0]);
        if name.eq_ignore_ascii_case(sb_uiscript::DEFAULT_NAME) {
            name.clear();
        } else if !sh.hub().settings().interfaces.contains_key(&name) {
            return err(format!("sb/use-ui!: no interface named {}", sb_lisp::go_quote(&name)));
        }
        if !sh.act_now() || sh.hub().settings().interface == name {
            return Ok(Value::Nil);
        }
        let hub = sh.hub().clone();
        std::thread::spawn(move || hub.use_ui(&name));
        Ok(Value::Nil)
    });
    def(interp, ctx, "sb/widget!", |sh, _, _, a| {
        nargs("sb/widget!", a, 1, 1)?;
        let g = to_go(&a[0])?;
        let serde_json::Value::Object(args) = g else {
            return err("sb/widget! takes a map, the same as show_widget");
        };
        if !sh.act_now() {
            return Ok(Value::Nil);
        }
        if !allow_rate(&mut sh.inner.mu.lock().notes, 6, Duration::from_secs(60)) {
            return err("sb/widget! shares the limit of 6 a minute with sb/notify!");
        }
        let hub = sh.hub().clone();
        std::thread::spawn(move || {
            if let Err(e) = hub.show_widget(args) {
                log::warn!("scripts: sb/widget!: {e}");
                if let Some(v) = hub.main_view() {
                    v.toast(&format!("Your script's widget did not show: {e}"));
                }
            }
        });
        Ok(Value::Nil)
    });
}

fn install_slots(interp: &mut Interp, ctx: &Ctx) {
    def(interp, ctx, "sb/defslot", |sh, env, interp, a| {
        nargs("sb/defslot", a, 2, 2)?;
        let name = keyword_arg("sb/defslot", &a[0])?;
        if !UI_SLOT_NAMES.contains_key(name.as_str()) {
            return err(format!(
                "sb/defslot has no slot :{name}; the slots are :header, :board, :tile, :railRow and :empty"
            ));
        }
        sh.register(env, interp, "slot", &name, "", &a[1], vec![])?;
        Ok(Value::Nil)
    });
}

fn install_read(interp: &mut Interp, ctx: &Ctx) {
    def(interp, ctx, "sb/hosts", |sh, _, _, a| {
        nargs("sb/hosts", a, 0, 0)?;
        let settings = sh.hub().settings();
        let mut out = vec![Value::map(map_of(vec![
            ("name", Value::str(sh.hub().here_label())),
            ("here", Value::Bool(true)),
            ("state", kw("connected")),
            ("placeable", Value::Bool(true)),
            ("cap", Value::Int(settings.session_cap)),
        ]))];
        for c in &settings.hosts {
            out.push(Value::map(map_of(vec![
                ("name", Value::str(c.name.as_str())),
                ("here", Value::Bool(false)),
                ("kind", Value::str(c.kind.as_str())),
                ("state", kw(&sh.hub().host_state(&c.name))),
                ("placeable", Value::Bool(c.placeable)),
                ("cap", Value::Int(c.cap)),
            ])));
        }
        Ok(Value::vector(out))
    });
    def(interp, ctx, "sb/operators", |sh, _, _, a| {
        nargs("sb/operators", a, 0, 0)?;
        let out = sh
            .hub()
            .settings()
            .operators
            .iter()
            .map(|o| {
                Value::map(map_of(vec![
                    ("name", Value::str(o.name.as_str())),
                    ("specialty", Value::str(o.specialty.as_str())),
                    ("agency", Value::str(o.agency.as_str())),
                    ("auto-pick", Value::Bool(o.auto_pick)),
                    ("agent", Value::str(sb_core::agent::provider_name(&o.provider))),
                    ("model", Value::str(o.model.as_str())),
                    ("host", Value::str(o.host.as_str())),
                    ("account", Value::str(o.account.as_str())),
                ]))
            })
            .collect();
        Ok(Value::vector(out))
    });
    def(interp, ctx, "sb/limits", |sh, _, _, a| {
        nargs("sb/limits", a, 0, 0)?;
        Ok(Value::vector(limits(sh)))
    });
    def(interp, ctx, "sb/limit", |sh, _, _, a| {
        nargs("sb/limit", a, 1, 2)?;
        let agent = name_str(&a[0]).to_lowercase();
        let account = a.get(1).map(str_val).unwrap_or_default();
        for l in limits(sh) {
            let Some(m) = l.as_map() else { continue };
            if map_str(m, "agent").to_lowercase() != agent {
                continue;
            }
            let name = map_str(m, "account");
            if account.is_empty() || name.to_lowercase() == account.to_lowercase() {
                return Ok(l.clone());
            }
        }
        Ok(Value::map(map_of(vec![
            ("agent", Value::str(agent)),
            ("account", Value::str(account)),
            ("five", Value::Float(0.0)),
            ("week", Value::Float(0.0)),
            ("unknown", Value::Bool(true)),
        ])))
    });
    def(interp, ctx, "sb/load", |_, _, _, a| {
        nargs("sb/load", a, 0, 0)?;
        let l = sb_core::ui_data::ui_load_sample(utc_now());
        Ok(Value::map(map_of(vec![
            ("overloaded", Value::Bool(l.overloaded())),
            ("load", Value::Float(l.load1)),
            ("cores", Value::Int(l.cores as i64)),
            ("free-memory", Value::Int(i64::from(l.mem_free))),
        ])))
    });
    def(interp, ctx, "sb/totals", |sh, _, _, a| {
        nargs("sb/totals", a, 0, 0)?;
        let (mut need, mut work, mut done) = (0i64, 0i64, 0i64);
        let mut spent = 0.0;
        let agents = sh.hub().agents();
        for ag in &agents {
            let s = ag.snapshot();
            match sb_core::group_of(s.state) {
                "need" => need += 1,
                "work" => work += 1,
                "done" => done += 1,
                _ => {}
            }
            if !s.cost_unknown {
                spent += s.cost;
            }
        }
        Ok(Value::map(map_of(vec![
            ("need", Value::Int(need)),
            ("work", Value::Int(work)),
            ("done", Value::Int(done)),
            ("sessions", Value::Int(agents.len() as i64)),
            ("archived", Value::Int(sh.hub().archived().len() as i64)),
            ("spent", Value::Float(spent)),
        ])))
    });
    def(interp, ctx, "sb/view", |sh, _, _, a| {
        nargs("sb/view", a, 0, 0)?;
        let Some(v) = sh.act_view() else {
            return Ok(Value::Nil);
        };
        if sh.dry() {
            return Ok(Value::Nil);
        }
        let Some(info) = v.view_info() else {
            return Ok(Value::Nil);
        };
        Ok(Value::map(map_of(vec![
            ("columns", Value::Int(info.columns)),
            ("goal", Value::str(info.goal)),
            ("project", Value::str(info.project)),
            ("host", Value::str(info.host)),
            ("selected", Value::str(info.selected)),
            ("open", Value::str(info.open)),
        ])))
    });
    def(interp, ctx, "sb/goal-spend", |sh, _, _, a| {
        nargs("sb/goal-spend", a, 1, 1)?;
        let name = match a[0].as_map() {
            Some(m) => map_str(m, "name"),
            None => str_val(&a[0]),
        };
        let mut total = 0.0;
        for ag in sh.hub().agents().into_iter().chain(sh.hub().archived()) {
            let s = ag.snapshot();
            if s.meta.goal == name {
                total += s.cost;
            }
        }
        Ok(Value::Float(total))
    });
    def(interp, ctx, "sb/usd", |_, _, _, a| {
        nargs("sb/usd", a, 1, 1)?;
        let f = match &a[0] {
            Value::Float(f) => *f,
            Value::Int(n) => *n as f64,
            _ => return err("sb/usd needs a number"),
        };
        Ok(Value::str(format!("${f:.2}")))
    });
    def(interp, ctx, "sb/hour", |_, _, _, a| {
        nargs("sb/hour", a, 0, 0)?;
        Ok(Value::Int(i64::from(sb_core::time::clock::now().0.hour())))
    });
    def(interp, ctx, "sb/basename", |_, _, _, a| {
        nargs("sb/basename", a, 1, 1)?;
        Ok(Value::str(slash_base(&str_val(&a[0]))))
    });
}

fn utc_now() -> chrono::DateTime<chrono::Utc> {
    sb_core::time::clock::now().0.with_timezone(&chrono::Utc)
}

fn limits(sh: &ScriptHost) -> Vec<Value> {
    let all = sh.hub().limits();
    let now = utc_now();
    let at = |t: &sb_core::GoTime| if t.is_zero() { None } else { Some(t.0.with_timezone(&chrono::Utc)) };
    let mut out = Vec::new();
    for k in sb_core::usage::limit_keys(all.keys()) {
        let Some(l) = all.get(&k) else { continue };
        if !l.has_five && !l.has_week {
            continue;
        }
        let mut m = map_of(vec![
            ("agent", Value::str(sb_core::usage::limit_provider(&k))),
            ("account", Value::str(sb_core::usage::limit_name(&k))),
        ]);
        if l.has_five {
            m = m.assoc(kw("five"), Value::Float(l.five)).assoc(kw("five-resets"), sb_core::ui_data::ui_resets(at(&l.five_resets), now));
        }
        if l.has_week {
            m = m.assoc(kw("week"), Value::Float(l.week)).assoc(kw("week-resets"), sb_core::ui_data::ui_resets(at(&l.week_resets), now));
        }
        out.push(Value::map(m));
    }
    out
}

/// Go `restrictRepo`: every `sb/` function a repo script may not use refuses with a clear error.
pub(crate) fn restrict_repo(interp: &mut Interp) {
    for name in interp.names() {
        if name.starts_with("sb/") && !REPO_ALLOWED.contains(&name.as_str()) {
            let n = name.clone();
            interp.def_fn(&name, move |_, _| Err(Error::msg(format!("a repo script cannot use {n}; only your own init.clj can"))));
        }
    }
}
