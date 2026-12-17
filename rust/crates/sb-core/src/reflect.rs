//! An operator session reflects before it ends: it writes what it learned to memory. Port of
//! reflect.go.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::agent::{Agent, AgentInner, Snapshot};
use crate::hub::Hub;
use crate::operator::{OperatorRun, OPMEM_CAP};
use crate::types::{Entry, EntryKind, Queued, Reflection, State};

pub const REFLECT_LEAD: &str = "[switchboard] This session is ending.";

/// How long a reflection may take before it is cut off.
pub const REFLECT_LIMIT: Duration = Duration::from_secs(120);
/// How often a reflection is checked for its end.
pub const REFLECT_TICK: Duration = Duration::from_millis(250);

static REFLECT_TICK_MS: AtomicU64 = AtomicU64::new(250);

pub fn reflect_tick() -> Duration {
    Duration::from_millis(REFLECT_TICK_MS.load(Ordering::Relaxed).max(1))
}

#[cfg(test)]
fn set_reflect_tick(d: Duration) -> Duration {
    let prev = REFLECT_TICK_MS.swap(d.as_millis().max(1) as u64, Ordering::Relaxed);
    Duration::from_millis(prev)
}

/// Warns that ending these sessions first takes up to two minutes.
pub fn reflect_note(titles: &[String]) -> String {
    match titles.len() {
        0 => String::new(),
        1 => format!("{} first takes up to 2 minutes to write what it learned to memory.", titles[0]),
        _ => format!("{} first take up to 2 minutes to write what they learned to memory.", titles.join(", ")),
    }
}

/// Where a session's last turn stood when it ended, as reflect.go reads its State:
/// Working/Starting/NeedsYou/Interrupted are mid-turn, Failed carries the error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndPhase {
    Settled,
    MidTurn,
    Failed(String),
}

/// The run log's outcome line: why it ended, mid-turn or after a failure, and how the
/// reflection went. `failed_err` is already one-lined (Go's oneLine(s.Err)).
pub fn outcome(why: &str, phase: &EndPhase, result: &str) -> String {
    let mut out = why.to_string();
    match phase {
        EndPhase::MidTurn => out += " mid-turn",
        EndPhase::Failed(err) => out += &format!(" after it failed: {err}"),
        EndPhase::Settled => {}
    }
    if !result.is_empty() {
        out += ", ";
        out += result;
    }
    out
}

/// "812 bytes" or "64 KB" / "1.5 KB", as the operators page shows memory size.
pub fn kb(n: usize) -> String {
    if n < 1024 {
        return format!("{n} bytes");
    }
    format!("{:.1} KB", n as f64 / 1024.0).replacen(".0 KB", " KB", 1)
}

/// The prompt that asks an operator session to write what it learned before it ends.
/// `memory` is the store's (size, cap) when its size could be read.
pub fn reflect_prompt(operator: &str, phase: &EndPhase, memory: Option<(usize, usize)>) -> String {
    let mut p = format!("{REFLECT_LEAD} Before it does, look back on it and keep what will help your later runs as {operator}: lasting facts about the user, this repo or your specialty, and what worked or did not. ");
    match phase {
        EndPhase::MidTurn => p += "Your last turn was cut short; reflect on what you have and do not finish it. ",
        EndPhase::Failed(_) => p += "Your last turn failed; reflect on what you have. ",
        EndPhase::Settled => {}
    }
    p += &format!("Write each lesson with the {} tool, scope repo when it only applies here. Replace entries this session showed to be out of date and delete ones it showed to be wrong. Leave out what the repo or this conversation already records. If you learned nothing lasting, write nothing. ", crate::operator::MEMORY_TOOL);
    if let Some((size, cap)) = memory {
        if size > cap {
            p += &format!("Your memory holds {}, over its limit of {}. Search it all, merge entries that overlap into one with replace, and delete the stale or least useful ones until it is under the limit. ", kb(size), kb(cap));
        }
    }
    p + "Do no other work. End with one sentence on what you kept."
}

/// Go `oneLine(s)` (agent.go): first trimmed line, capped at 160 runes with an ellipsis.
pub fn one_line(s: &str) -> String {
    let mut s = s.trim().to_string();
    if let Some(i) = s.find('\n') {
        s.truncate(i);
        s += " …";
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() > 160 {
        let mut out: String = chars[..160].iter().collect();
        out.push('…');
        return out;
    }
    s
}

/// Go `sentFrom(es, from, text)`.
pub fn sent_from(es: &[Entry], from: usize, text: &str) -> bool {
    from <= es.len() && es[from..].iter().any(|e| e.kind == EntryKind::User && e.text == text)
}

/// Maps a session [`Snapshot`] to [`EndPhase`].
pub fn end_phase_of(st: State, err: &str) -> EndPhase {
    match st {
        State::Working | State::Starting | State::NeedsYou | State::Interrupted => EndPhase::MidTurn,
        State::Failed => EndPhase::Failed(one_line(err)),
        _ => EndPhase::Settled,
    }
}

/// Go `outcome(why, s, result)`.
pub fn outcome_for(why: &str, s: &Snapshot, result: &str) -> String {
    outcome(why, &end_phase_of(s.state, &s.err), result)
}

/// Go `reflectPrompt(run, st)`.
pub fn reflect_prompt_for(run: &OperatorRun, st: State) -> String {
    let mem = run.store.size().ok().map(|sz| (sz, OPMEM_CAP));
    reflect_prompt(&run.op.name, &end_phase_of(st, ""), mem)
}

impl AgentInner {
    /// Go `Agent.owesReflection()`, with `a.mu` held.
    pub fn owes_reflection(&self, a: &Arc<Agent>) -> bool {
        let m = &self.meta;
        !m.operator.is_empty()
            && m.unreflected
            && m.cloud.is_none()
            && (self.p.is_none() || self.mem_tool)
            && !self.waits_for_host(a)
    }
}

impl Agent {
    /// Go `Agent.noteMemoryTool(has)`.
    pub fn note_memory_tool(&self, has: bool) {
        self.mu.lock().mem_tool = has;
    }

    /// Go `Agent.reflecting()`.
    pub fn reflecting(&self) -> bool {
        self.mu.lock().refl.is_some()
    }

    /// Go `Agent.reflectsInBulk()`.
    pub fn reflects_in_bulk(self: &Arc<Self>) -> bool {
        let i = self.mu.lock();
        i.refl.is_some() || (i.p.is_some() && i.owes_reflection(self))
    }

    /// Go `Agent.reflectsOnEnd()`.
    pub fn reflects_on_end(self: &Arc<Self>) -> bool {
        let i = self.mu.lock();
        i.refl.is_some() || i.owes_reflection(self)
    }
}

/// Delivers the queued reflection prompt to the driver without depending on `Agent::deliver`
/// (which core-A is still porting).
pub(crate) fn deliver_queued_prompt(a: &Arc<Agent>) {
    let next = {
        let mut i = a.mu.lock();
        if i.busy() || i.queue.is_empty() {
            return;
        }
        let q = i.queue.remove(0);
        if i.p.is_none() {
            match a.drv().launch(a) {
                Ok(p) => i.p = Some(p),
                Err(e) => {
                    drop(i);
                    a.fail(&e.to_string());
                    return;
                }
            }
        }
        i.add_entry(Entry {
            kind: EntryKind::User,
            text: q.text.clone(),
            from: q.from.clone(),
            ..Default::default()
        });
        i.state = State::Working;
        i.activity = "Thinking".into();
        q
    };
    a.changed();
    if let Err(e) = a.drv().send(a, &next.text, &next.images) {
        a.fail(&e.to_string());
    }
}

impl Hub {
    /// Go `Hub.wrapUp(a, why, then, skip)`.
    pub fn wrap_up(
        self: &Arc<Self>,
        a: &Arc<Agent>,
        why: &str,
        then: impl FnOnce() + Send + 'static,
        skip: bool,
    ) {
        let mut extra = serde_json::Map::new();
        extra.insert("reason".into(), why.into());
        self.scripts().event("session-ending", Some(a), Some(extra));

        let mut then: Option<Box<dyn FnOnce() + Send>> = Some(Box::new(then));
        let (fresh, r_opt) = {
            let mut i = a.mu.lock();
            if let Some(r) = i.refl.clone() {
                (false, Some(r))
            } else if i.owes_reflection(a) && !self.quitting.load(Ordering::SeqCst) {
                let r = Arc::new(Reflection::default());
                r.mu.lock().thens.push(then.take().unwrap());
                i.refl = Some(r.clone());
                (true, Some(r))
            } else {
                (false, None)
            }
        };
        if fresh {
            let h = self.clone();
            let a2 = a.clone();
            let r = r_opt.unwrap();
            let why = why.to_string();
            std::thread::spawn(move || h.reflect(a2, r, why));
            return;
        }
        if let Some(r) = r_opt {
            let ending = {
                let mut ri = r.mu.lock();
                if !ri.ending {
                    ri.thens.push(then.take().unwrap());
                    false
                } else {
                    true
                }
            };
            if ending {
                if let Some(f) = then.take() {
                    f();
                }
            } else if skip {
                r.cancel();
            }
            return;
        }
        let before = a.snapshot();
        if let Some(f) = then.take() {
            f();
        }
        if !self.quitting.load(Ordering::SeqCst) {
            if let Some(run) = self.operator_run_for(before.meta.clone()) {
                self.finish_run(a, &run, &outcome_for(why, &before, ""), true);
            }
        }
    }

    /// Go `Hub.reflect(a, r, why)`.
    pub fn reflect(self: &Arc<Self>, a: Arc<Agent>, r: Arc<Reflection>, why: String) {
        let before = a.snapshot();
        let run = self.operator_run_for(before.meta.clone());
        let result = match &run {
            Some(run) => self.await_reflection(&a, &r, run, &before),
            None => String::new(),
        };
        let thens = {
            let mut ri = r.mu.lock();
            ri.ending = true;
            std::mem::take(&mut ri.thens)
        };
        a.mu.lock().meta.unreflected = false;
        for then in thens {
            then();
        }
        if let Some(run) = &run {
            self.finish_run(&a, run, &outcome_for(&why, &before, &result), false);
        }
        let gone = !self.agents().iter().any(|x| Arc::ptr_eq(x, &a));
        let prompt_id = r.prompt.load(Ordering::SeqCst);
        let (resend, stopping) = {
            let mut i = a.mu.lock();
            i.refl = None;
            let sent_since = i.queue.iter().any(|q| q.id > prompt_id);
            let resend = sent_since && !gone && !self.quitting.load(Ordering::SeqCst);
            let stopping = i.p.is_some() && i.stop_asked;
            if resend && stopping {
                i.send_after_stop = true;
            } else if resend && i.p.is_none() {
                i.stop_asked = false;
            }
            (resend, stopping)
        };
        a.changed();
        self.save();
        if resend && !stopping {
            std::thread::spawn(move || deliver_queued_prompt(&a));
        }
    }

    /// Go `Hub.awaitReflection(a, r, run, before)`.
    pub fn await_reflection(
        self: &Arc<Self>,
        a: &Arc<Agent>,
        r: &Arc<Reflection>,
        run: &OperatorRun,
        before: &Snapshot,
    ) -> String {
        let from = before.entries.len();
        let text = reflect_prompt_for(run, before.state);
        let (pend, id, live) = {
            let mut i = a.mu.lock();
            let pend = std::mem::take(&mut i.pending);
            i.queue_id += 1;
            let id = i.queue_id;
            r.prompt.store(id, Ordering::SeqCst);
            i.queue.push(Queued {
                id,
                text: text.clone(),
                from: "switchboard".into(),
                ..Default::default()
            });
            let live = i.p.is_some() && (i.busy() || i.state == State::NeedsYou);
            (pend, id, live)
        };
        for p in pend {
            if let Some(decide) = &p.decide {
                decide(false);
                continue;
            }
            a.drv().answer(
                a,
                &p,
                false,
                false,
                &BTreeMap::new(),
                "Switchboard declined this because the session is ending.",
            );
        }
        a.changed();
        if live {
            a.drv().interrupt(a);
        } else {
            deliver_queued_prompt(a);
        }

        let mut result = "reflected".to_string();
        let limit = crossbeam_channel::after(REFLECT_LIMIT);
        let tick = crossbeam_channel::tick(reflect_tick());
        loop {
            crossbeam_channel::select! {
                recv(r.skip_rx) -> _ => {
                    result = "reflection skipped".into();
                    break;
                }
                recv(limit) -> _ => {
                    result = "reflection cut off".into();
                    break;
                }
                recv(tick) -> _ => {
                    let s = a.snapshot();
                    if sent_from(&s.entries, from, &text) && !s.state.busy() && s.state != State::NeedsYou {
                        break;
                    }
                }
            }
        }
        let s = a.snapshot();
        if result == "reflected" && (s.state == State::Failed || !s.err.is_empty()) {
            result = "reflection failed".into();
        }
        a.mu.lock().queue.retain(|q| q.id != id);
        result
    }

    /// Go `Hub.finishRun(a, run, outcome, keep)`.
    pub fn finish_run(&self, a: &Arc<Agent>, run: &OperatorRun, outcome: &str, keep: bool) {
        let s = a.snapshot();
        let cost = (!s.cost_unknown).then_some(s.cost);
        let _ = run.finish(outcome, cost, keep);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The prompt half of TestReflectOverCap; the memory store is sb-opmem's.
    #[test]
    fn reflect_over_cap() {
        let cap = 64 << 10;
        assert!(!reflect_prompt("Arthur", &EndPhase::Settled, Some((10, cap))).contains("over its limit"), "asked to merge under the cap");
        let p = reflect_prompt("Arthur", &EndPhase::Settled, Some((cap + 1, cap)));
        assert!(p.contains("over its limit of 64 KB"), "not asked to merge over the cap: {p}");
        assert!(p.starts_with("[switchboard] This session is ending."));
        assert!(reflect_prompt("Arthur", &EndPhase::MidTurn, None).contains("cut short"));
    }

    #[test]
    fn outcomes_say_how_the_session_ended() {
        assert_eq!(outcome("stopped", &EndPhase::Settled, ""), "stopped");
        assert_eq!(outcome("stopped", &EndPhase::MidTurn, "reflected"), "stopped mid-turn, reflected");
        assert_eq!(outcome("removed", &EndPhase::Failed("boom".into()), "reflection failed"), "removed after it failed: boom, reflection failed");
        assert_eq!(kb(1536), "1.5 KB");
        assert_eq!(kb(2048), "2 KB");
        assert_eq!(kb(5), "5 bytes");
    }

    #[test]
    fn reflect_note_counts_the_sessions() {
        assert_eq!(reflect_note(&[]), "");
        assert_eq!(reflect_note(&["A".into()]), "A first takes up to 2 minutes to write what it learned to memory.");
        assert_eq!(reflect_note(&["A".into(), "B".into()]), "A, B first take up to 2 minutes to write what they learned to memory.");
    }

    use crate::operator::{set_operators_home_override, OpMemEntry, OPERATORS_HOME_TEST_LOCK};
    use crate::proc::Proc;
    use crate::traits::Driver;
    use crate::types::{CloudRef, Image, Meta, Operator, Pending};
    use parking_lot::Mutex;

    #[derive(Default)]
    struct StubDriver {
        sent: Mutex<Vec<String>>,
    }

    impl StubDriver {
        fn delivered(&self) -> Vec<String> {
            self.sent.lock().clone()
        }
        fn reflections(&self) -> usize {
            self.delivered().iter().filter(|s| s.contains("This session is ending")).count()
        }
    }

    fn end_turn(a: &Arc<Agent>) {
        let has_queue = {
            let mut i = a.mu.lock();
            i.state = State::Done;
            i.activity.clear();
            !i.queue.is_empty()
        };
        a.changed();
        if has_queue {
            deliver_queued_prompt(a);
        }
    }

    impl Driver for StubDriver {
        fn launch(&self, _a: &Arc<Agent>) -> anyhow::Result<Arc<Proc>> {
            Ok(Arc::new(Proc::new("")))
        }
        fn send(&self, _a: &Arc<Agent>, text: &str, _imgs: &[Image]) -> anyhow::Result<()> {
            self.sent.lock().push(text.to_string());
            Ok(())
        }
        fn interrupt(&self, a: &Arc<Agent>) {
            let a2 = a.clone();
            std::thread::spawn(move || end_turn(&a2));
        }
        fn answer(&self, _a: &Arc<Agent>, _p: &Arc<Pending>, _al: bool, _alw: bool, _an: &BTreeMap<String, String>, _r: &str) {}
        fn set_mode(&self, _a: &Arc<Agent>, _m: &str) {}
        fn set_effort(&self, _a: &Arc<Agent>, _e: &str) {}
        fn history(&self, _a: &Arc<Agent>) {}
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    struct ReflectFixture {
        _dir: tempfile::TempDir,
        prev_home: Option<std::path::PathBuf>,
        prev_tick: Duration,
        hub: Arc<Hub>,
        agent: Arc<Agent>,
        drv: Arc<StubDriver>,
        run: OperatorRun,
    }

    impl Drop for ReflectFixture {
        fn drop(&mut self) {
            set_reflect_tick(self.prev_tick);
            set_operators_home_override(self.prev_home.take());
        }
    }

    fn operator_agent() -> ReflectFixture {
        let dir = tempfile::tempdir().unwrap();
        let prev_home = set_operators_home_override(Some(dir.path().join("operators")));
        let prev_tick = set_reflect_tick(Duration::from_millis(1));
        let hub = Hub::new(Default::default(), "");
        let op = hub.save_operator(Operator { name: "Arthur".into(), ..Default::default() }).unwrap();
        let cwd = dir.path().join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let agent = Agent::new(
            Arc::downgrade(&hub),
            Meta {
                id: crate::agent::new_id(),
                cwd: cwd.to_string_lossy().into_owned(),
                mode: "default".into(),
                operator: op.id,
                ..Default::default()
            },
        );
        hub.mu.lock().agents.push(agent.clone());
        let drv = Arc::new(StubDriver::default());
        agent.set_driver(drv.clone());
        agent.note_memory_tool(true);
        let run = hub.operator_run_for(agent.meta()).unwrap();
        run.log_start();
        ReflectFixture { _dir: dir, prev_home, prev_tick, hub, agent, drv, run }
    }

    fn send_user(a: &Arc<Agent>, text: &str) {
        {
            let mut i = a.mu.lock();
            i.meta.unreflected = true;
            i.enqueue(text, "user");
        }
        deliver_queued_prompt(a);
    }

    fn stop_agent(h: &Arc<Hub>, a: &Arc<Agent>) {
        let a2 = a.clone();
        h.wrap_up(a, "stopped", move || a2.release(), true);
    }

    fn exit_agent(a: &Arc<Agent>) {
        let p = a.proc();
        if let Some(p) = p {
            a.exited(&p, None);
        }
    }

    fn last_outcome(run: &OperatorRun) -> String {
        let runs = run.store.runs().unwrap();
        assert!(!runs.is_empty(), "runs empty");
        runs.last().unwrap().outcome.clone()
    }

    fn until(cond: impl Fn() -> bool) {
        for _ in 0..2000 {
            if cond() {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("timed out");
    }

    // Port of reflect_test.go TestReflectTrigger.
    #[test]
    fn reflect_trigger() {
        let _g = OPERATORS_HOME_TEST_LOCK.lock();
        let fx = operator_agent();

        stop_agent(&fx.hub, &fx.agent);
        assert_eq!(fx.drv.reflections(), 0);
        assert_eq!(last_outcome(&fx.run), "stopped");

        send_user(&fx.agent, "fix it");
        end_turn(&fx.agent);
        stop_agent(&fx.hub, &fx.agent);
        until(|| fx.drv.reflections() == 1 && fx.agent.snapshot().state.busy());
        assert_eq!(fx.agent.snapshot().activity, "Reflecting");
        end_turn(&fx.agent);
        until(|| !fx.agent.reflecting());
        assert_eq!(last_outcome(&fx.run), "stopped, reflected");
        assert!(!fx.agent.snapshot().meta.unreflected, "still unreflected");

        stop_agent(&fx.hub, &fx.agent);
        assert_eq!(fx.drv.reflections(), 1, "reflected again with no new work");

        exit_agent(&fx.agent);
        send_user(&fx.agent, "more");
        end_turn(&fx.agent);
        stop_agent(&fx.hub, &fx.agent);
        until(|| fx.drv.reflections() == 2);
        stop_agent(&fx.hub, &fx.agent);
        until(|| !fx.agent.reflecting());
        assert_eq!(last_outcome(&fx.run), "stopped, reflection skipped");
    }

    // Port of reflect_test.go TestReflectMidTurn.
    #[test]
    fn reflect_mid_turn() {
        let _g = OPERATORS_HOME_TEST_LOCK.lock();
        let fx = operator_agent();
        send_user(&fx.agent, "fix it");
        stop_agent(&fx.hub, &fx.agent);
        until(|| fx.drv.reflections() == 1);
        assert!(fx.drv.delivered()[1].contains("cut short"), "prompt {:?}", fx.drv.delivered()[1]);
        end_turn(&fx.agent);
        until(|| !fx.agent.reflecting());
        assert_eq!(last_outcome(&fx.run), "stopped mid-turn, reflected");
    }

    // Port of reflect_test.go TestReflectCloud.
    #[test]
    fn reflect_cloud() {
        let _g = OPERATORS_HOME_TEST_LOCK.lock();
        let fx = operator_agent();
        send_user(&fx.agent, "fix it");
        end_turn(&fx.agent);
        fx.agent.mu.lock().meta.cloud = Some(CloudRef::default());
        stop_agent(&fx.hub, &fx.agent);
        assert_eq!(fx.drv.reflections(), 0);
        assert!(!fx.agent.reflecting());
    }

    // Port of reflect_test.go TestReflectOverCap (with real OperatorRun store).
    #[test]
    fn reflect_over_cap_with_store() {
        let _g = OPERATORS_HOME_TEST_LOCK.lock();
        let fx = operator_agent();
        assert!(!reflect_prompt_for(&fx.run, State::Done).contains("over its limit"));
        fx.run.store.put(OpMemEntry { body: "x".repeat(OPMEM_CAP + 1), ..Default::default() }).unwrap();
        assert!(reflect_prompt_for(&fx.run, State::Done).contains("over its limit"));
    }
}
