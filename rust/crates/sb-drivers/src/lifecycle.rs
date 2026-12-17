//! Session lifecycle operations over `Arc<Agent>` and `Arc<Hub>`:
//! delivery, mid-turn steering, queuing, editing queued messages, interrupt,
//! permission answers, stop/halt, exit handling, and mode/effort updates.
//!
//! Port of `agent.go` lines 539–1561. Written as free functions taking `&Arc<Agent>`
//! / `&Arc<Hub>` per `crates/sb-core/ARCH.md` so `sb-drivers` never modifies `sb-core`.

use sb_core::agent::{message_origin, provider_name, turn_source, user_from, Agent, AgentInner};
use sb_core::hub::Hub;
use sb_core::proc::Proc;
use sb_core::time::GoTime;
use sb_core::types::{Entry, EntryKind, Image, Meta, Pending, Queued, State, HERE};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Go `withdrawnAskReason` (stale_ask.go).
pub const WITHDRAWN_ASK_REASON: &str = "The user answered the original question directly.";

/// Go `readOnlyRefusal` (agent.go).
pub const READ_ONLY_REFUSAL: &str =
    "This conversation is read-only. Switchboard refused this without asking the user. Do not try to change files or run commands; answer from what you can read.";

/// Creates a new `Agent`, registers it on `hub`, and notifies attached views (Go `Hub.New`).
pub fn new_agent(hub: &Arc<Hub>, mut m: Meta) -> Arc<Agent> {
    if m.id.is_empty() {
        m.id = sb_core::agent::new_id();
    }
    if m.created.is_zero() {
        m.created = GoTime::now();
    }
    if m.mode.is_empty() {
        m.mode = hub.settings().mode;
        if m.mode.is_empty() {
            m.mode = "default".into();
        }
    }
    if m.repo.is_empty() && m.host.is_empty() && !m.cwd.is_empty() {
        let root = sb_repo::Direct::default().root(&m.cwd);
        if !root.is_empty() {
            m.repo = root;
        }
    }
    let a = Agent::new(Arc::downgrade(hub), m);
    let _ = a.drv();
    hub.mu.lock().agents.push(a.clone());
    hub.each(|v| v.agent_added(&a));
    a
}

/// Go `Agent.Send`.
pub fn send(a: &Arc<Agent>, text: &str) {
    send_from(a, text, "");
}

/// Go `Agent.SendFrom`.
pub fn send_from(a: &Arc<Agent>, text: &str, from: &str) {
    deliver(a, text, from, Vec::new());
}

/// Go `Agent.SendImages`.
pub fn send_images(a: &Arc<Agent>, text: &str, imgs: Vec<Image>) {
    deliver(a, text, "", imgs);
}

/// Go `Agent.Queue`.
pub fn queue(a: &Arc<Agent>, text: &str, from: &str, deny_pending: bool) -> (bool, Option<Arc<Pending>>) {
    let text = text.trim();
    let _ = a.drv();
    wake_host(a);
    let (held, waiting) = {
        let mut i = a.mu.lock();
        let waiting = i.blocking_prompt(deny_pending);
        let held = !text.is_empty()
            && (i.refl.is_some()
                || (i.busy() && !i.steerable(a))
                || i.editing != 0
                || waiting.is_some()
                || i.waits_for_host(a));
        if held {
            i.enqueue(text, from);
        }
        (held, waiting)
    };
    if held {
        a.changed();
    }
    (held, waiting)
}

/// Go `Agent.ClearQueued`.
pub fn clear_queued(a: &Arc<Agent>, id: i64) {
    {
        let mut i = a.mu.lock();
        i.drop_queued(id);
    }
    a.changed();
    flush(a);
}

/// Go `Agent.BeginEdit`.
pub fn begin_edit(a: &Arc<Agent>, id: i64) -> Option<String> {
    let res = {
        let mut i = a.mu.lock();
        let found = i.queue.iter().find(|q| q.id == id && q.from != "widget").map(|q| q.text.clone());
        if found.is_some() {
            i.editing = id;
        }
        found
    };
    a.changed();
    res
}

/// Go `Agent.SwitchEdit`.
pub fn switch_edit(a: &Arc<Agent>, from: i64, to: i64) -> Option<String> {
    let found = {
        let mut i = a.mu.lock();
        let found = i.queue.iter().find(|q| q.id == to && q.from != "widget").map(|q| q.text.clone());
        if found.is_some() {
            i.editing = to;
        } else if i.editing == from {
            i.editing = 0;
        }
        found
    };
    a.changed();
    if found.is_none() {
        let a2 = a.clone();
        std::thread::spawn(move || flush(&a2));
    }
    found
}

/// Go `Agent.EndEdit`.
pub fn end_edit(a: &Arc<Agent>, id: i64, text: &str, save: bool) {
    let text = text.trim();
    {
        let mut i = a.mu.lock();
        if i.editing == id {
            i.editing = 0;
        }
        let has_imgs = i.queue.iter().any(|q| q.id == id && !q.images.is_empty());
        if save && text.is_empty() && !has_imgs {
            i.drop_queued(id);
        }
        if save {
            for q in &mut i.queue {
                if q.id == id {
                    q.text = text.to_string();
                }
            }
        }
    }
    a.changed();
    flush(a);
}

/// Go `Agent.SendNow`.
pub fn send_now(a: &Arc<Agent>, text: &str) -> bool {
    send_now_images(a, text, Vec::new())
}

/// Go `Agent.SendNowImages`.
pub fn send_now_images(a: &Arc<Agent>, text: &str, imgs: Vec<Image>) -> bool {
    let text = text.trim();
    let live = {
        let mut i = a.mu.lock();
        if !text.is_empty() || !imgs.is_empty() {
            i.enqueue_with(text, "", imgs);
        }
        i.editing = 0;
        i.busy() && i.p.is_some() && !i.compacting && i.refl.is_none()
    };
    a.changed();
    if live {
        a.drv().interrupt(a);
        return true;
    }
    send_from(a, "", "");
    false
}

/// Go `Agent.Interrupt`.
pub fn interrupt(a: &Arc<Agent>) {
    if a.running() {
        a.drv().interrupt(a);
    }
}

/// Go `Agent.Stop` / `halt`.
pub fn stop(a: &Arc<Agent>) {
    halt(a);
}

/// Go `Agent.halt`.
pub fn halt(a: &Arc<Agent>) {
    let hub = a.hub();
    let (p, idle, away) = {
        let mut i = a.mu.lock();
        let p = i.p.clone();
        i.stopped = true;
        i.stop_asked = true;
        i.meta.resume_at = GoTime::zero();
        i.meta.held = false;
        let idle = p.is_none() && i.state != State::Ended;
        if idle {
            i.state = State::Ended;
            i.activity.clear();
        }
        let mut away = None;
        if !i.meta.host_proc.is_empty() {
            if let Some(h) = &hub {
                if h.hosts().host_state(&i.meta.host) != sb_core::traits::HostState::Connected {
                    let proc_ref = std::mem::take(&mut i.meta.host_proc);
                    away = Some(sb_core::types::PendingCleanup {
                        meta: i.meta.clone(),
                        proc: proc_ref,
                        ..Default::default()
                    });
                }
            }
        }
        (p, idle, away)
    };
    if let (Some(c), Some(h)) = (away.as_ref(), hub.as_ref()) {
        h.queue_cleanup(c.clone());
    }
    if let Some(p) = p {
        p.stop();
    }
    if idle || away.is_some() {
        a.changed();
    }
}

/// Go `Agent.Answer`.
pub fn answer(
    a: &Arc<Agent>,
    req_id: &str,
    allow: bool,
    always: bool,
    answers: &BTreeMap<String, String>,
) -> bool {
    resolve(a, req_id, allow, always, answers, "")
}

/// Go `Agent.Withdraw`.
pub fn withdraw(a: &Arc<Agent>, req_id: &str) -> bool {
    resolve(a, req_id, false, false, &BTreeMap::new(), WITHDRAWN_ASK_REASON)
}

/// Go `Agent.resolve`.
pub fn resolve(
    a: &Arc<Agent>,
    req_id: &str,
    allow: bool,
    always: bool,
    answers: &BTreeMap<String, String>,
    reason: &str,
) -> bool {
    let p = {
        let mut i = a.mu.lock();
        if i.meta.cloud.is_some() {
            return false;
        }
        let pos = i.pending.iter().position(|q| q.req_id == req_id);
        let Some(pos) = pos else { return false };
        let p = i.pending.remove(pos);
        if i.pending.is_empty() && i.state == State::NeedsYou {
            let between_turns = i.asked_from == State::Background || i.asked_from == State::Done;
            if between_turns {
                i.state = State::Background;
                i.activity.clear();
                i.settle();
            } else {
                i.state = State::Working;
                i.activity = "Thinking".into();
            }
        }
        p
    };
    a.changed();
    if let Some(decide) = &p.decide {
        decide(allow);
    } else {
        a.drv().answer(a, &p, allow, always, answers, reason);
    }
    flush(a);
    true
}

/// Go `Agent.SetMode` (without repo policy check; callers with policy can check before calling).
pub fn set_mode(a: &Arc<Agent>, mode: &str) {
    {
        let mut i = a.mu.lock();
        if i.meta.about.is_some() && mode != "plan" {
            return;
        }
        i.meta.mode = mode.into();
    }
    if let Some(h) = a.hub() {
        std::thread::spawn(move || h.save());
    }
    if a.running() {
        a.drv().set_mode(a, mode);
    }
    a.changed();
}

/// Go `Agent.SetEffort`.
pub fn set_effort(a: &Arc<Agent>, effort: &str) {
    {
        let mut i = a.mu.lock();
        i.meta.effort = effort.into();
    }
    if let Some(h) = a.hub() {
        std::thread::spawn(move || h.save());
    }
    if a.running() {
        a.drv().set_effort(a, effort);
    }
    a.changed();
}

/// Go `Agent.flush`.
pub fn flush(a: &Arc<Agent>) {
    let _ = a.drv();
    let ready = {
        let i = a.mu.lock();
        (i.state == State::Done || i.state == State::Background || i.steerable(a))
            && i.editing == 0
            && !i.queue.is_empty()
    };
    if ready {
        send_from(a, "", "");
    }
}

/// Go `Agent.flushQueued`.
pub fn flush_queued(a: &Arc<Agent>) {
    let _ = a.drv();
    let ready = {
        let i = a.mu.lock();
        (!i.busy() || i.steerable(a))
            && i.editing == 0
            && !i.queue.is_empty()
            && !i.waits_for_host(a)
            && !i.stop_asked
            && !i.setting_up
    };
    if ready {
        send_from(a, "", "");
    }
}

/// Go `Agent.exited`: identical to `sb_core::Agent::exited` except the deferred
/// `flush_queued` uses `lifecycle::flush_queued` so it works before `sb_core::Agent::deliver`
/// is finished.
pub fn exited(a: &Arc<Agent>, p: &Arc<Proc>, err: Option<String>) {
    let hub = a.hub();
    let waiting;
    {
        let mut i = a.mu.lock();
        if !i.p.as_ref().is_some_and(|x| Arc::ptr_eq(x, p)) {
            return;
        }
        let between = i.state == State::Done && i.pending.is_empty();
        let background = i.state == State::Background;
        i.p = None;
        i.unread.clear();
        i.turn_msgs.clear();
        i.meta.host_proc.clear();
        i.compacting = false;
        i.effort_seen.clear();
        i.station.clear();
        i.turn.clear();
        i.subs.clear();
        i.sub_order.clear();
        i.cost_base += i.proc_cost;
        i.proc_cost = 0.0;
        i.pending.clear();
        i.activity.clear();
        let label = hub
            .as_ref()
            .map(|h| h.hosts().host_label(&i.meta.host))
            .unwrap_or_else(|| if i.meta.host.is_empty() { HERE.into() } else { i.meta.host.clone() });
        let reaped = p.reaped.load(Ordering::SeqCst);
        let lost = p.lost.load(Ordering::SeqCst);
        if reaped && !i.stopped {
            let mut what = "between turns";
            if between {
                i.state = State::Done;
            } else {
                i.state = State::Interrupted;
                what = "in the middle of its turn";
                if i.meta.last != "background" {
                    i.meta.last = "interrupted".into();
                }
            }
            i.add_entry(Entry {
                kind: EntryKind::Note,
                text: format!(
                    "The helper on {label} ended the agent {what} after it was quiet for its limit while Switchboard was away. A message resumes it."
                ),
                ..Default::default()
            });
            if i.state == State::Interrupted {
                if let Some(h) = &hub {
                    h.note_interrupted(a);
                }
            }
        } else if lost && !i.stopped && between {
            i.state = State::Done;
        } else if lost && !i.stopped {
            i.state = State::Interrupted;
            let mut what = "this turn";
            if background {
                i.meta.last = "background".into();
                what = "its background work";
            } else if i.meta.last != "background" {
                i.meta.last = "interrupted".into();
            }
            i.add_entry(Entry {
                kind: EntryKind::Note,
                text: format!("The connection to {label} dropped, which ended {what}"),
                ..Default::default()
            });
            if let Some(h) = &hub {
                h.note_interrupted(a);
            }
        } else if let (Some(e), false) = (err, i.stopped) {
            i.state = State::Failed;
            i.err = p.stderr().trim().to_string();
            if i.err.is_empty() {
                i.err = e;
            }
            let text = format!("{} exited: {}", provider_name(&i.meta.provider), i.err);
            i.add_entry(Entry { kind: EntryKind::Error, text, ..Default::default() });
        } else {
            i.state = State::Ended;
        }
        waiting = !i.queue.is_empty() && i.send_after_stop;
        i.send_after_stop = false;
        if waiting {
            i.stop_asked = false;
        }
    }
    a.changed();
    if waiting {
        let a2 = a.clone();
        std::thread::spawn(move || flush_queued(&a2));
    }
}

/// Go `Agent.deliver` (agent.go lines 825–1038).
pub fn deliver(a: &Arc<Agent>, text: &str, from: &str, imgs: Vec<Image>) {
    let hub = a.hub();
    let mut text = text.trim().to_string();
    if !text.is_empty() && (from.is_empty() || from == "dispatcher") {
        if let Some(h) = &hub {
            if !Arc::ptr_eq(a, &h.dispatcher) {
                let t = h.scripts().rewrite(a, &text, from);
                if t != text {
                    a.mu.lock().rewrites.insert(t.clone(), text);
                    text = t;
                }
            }
        }
    }
    if !text.is_empty() && from != "switchboard" && !text.starts_with("[switchboard]") {
        let mut i = a.mu.lock();
        if i.meta.prompt.is_empty() {
            i.meta.prompt = text.clone();
        }
    }
    wake_host(a);
    if a.meta().cloud.is_some() {
        if !imgs.is_empty() {
            a.mu.lock().add_entry(Entry {
                kind: EntryKind::Error,
                text: "A cloud session takes text only; the images were not sent.".into(),
                ..Default::default()
            });
            a.changed();
        }
        if text.is_empty() {
            return;
        }
        if let Some(h) = &hub {
            if let Err(e) = crate::cloud::cloud_send(h, a, &text) {
                a.mu.lock().add_entry(Entry { kind: EntryKind::Error, text: e.to_string(), ..Default::default() });
                a.changed();
            }
        }
        return;
    }

    let has = !text.is_empty() || !imgs.is_empty();
    let drv = a.drv();
    let steer;
    let running;
    let old;
    let send_text;
    let send_imgs;
    let declined;
    let msgs;
    {
        let mut i = a.mu.lock();
        i.claimed = false;
        if has && i.refl.is_some() {
            i.enqueue_with(&text, from, imgs);
            drop(i);
            a.changed();
            return;
        }
        let stopping = i.p.is_some() && i.stop_asked;
        steer = i.steerable(a);
        if !steer
            && (i.busy()
                || i.setting_up
                || i.editing != 0
                || (from == "dispatcher" && i.blocking_prompt(true).is_some())
                || i.waits_for_host(a)
                || stopping)
        {
            if has {
                i.enqueue_with(&text, from, imgs);
                if stopping {
                    i.send_after_stop = true;
                }
            }
            drop(i);
            if has {
                a.changed();
            }
            return;
        }
        let refl_prompt = i.refl.as_ref().map(|r| r.prompt.load(Ordering::SeqCst));
        let mut drained = Vec::new();
        let mut kept = Vec::new();
        for q in std::mem::take(&mut i.queue) {
            if (steer && q.from == "widget") || refl_prompt.is_some_and(|pid| q.id != pid) {
                kept.push(q);
            } else {
                drained.push(q);
            }
        }
        if has {
            drained.push(Queued { id: 0, text: text.clone(), from: from.into(), editing: false, images: imgs });
        }
        if drained.is_empty() {
            i.queue = kept;
            return;
        }
        i.queue = kept;
        i.meta.held = false;
        let mut texts = Vec::new();
        let mut said = Vec::new();
        let mut all_imgs = Vec::new();
        for q in &drained {
            if !q.text.is_empty() {
                texts.push(q.text.clone());
            }
            all_imgs.extend(q.images.iter().cloned());
            if q.from != "widget" {
                said.push(q.clone());
            }
        }
        let mut old_proc = None;
        let mut is_running = true;
        if !steer {
            if i.p.is_some()
                && i.proc_model != i.meta.model
                && i.state != State::NeedsYou
                && !i.has_background()
            {
                old_proc = i.p.take();
                i.cost_base += i.proc_cost;
                i.proc_cost = 0.0;
            }
            is_running = i.p.is_some();
        }
        let joined = texts.join("\n\n");
        let send = if !i.note.is_empty() {
            format!("{}\n\n{joined}", std::mem::take(&mut i.note))
        } else {
            joined
        };
        note_origins(&mut i, &said, &send);
        if steer {
            for q in &said {
                i.add_entry(Entry {
                    kind: EntryKind::User,
                    text: q.text.clone(),
                    images: q.images.clone(),
                    from: user_from(&q.from),
                    ..Default::default()
                });
            }
            i.unread.push(drained);
            drop(i);
            a.changed();
            if let Err(e) = a.drv().send(a, &send, &all_imgs) {
                a.fail(&e.to_string());
            }
            return;
        }
        if !is_running {
            i.stopped = false;
            i.stop_asked = false;
            i.proc_model = i.meta.model.clone();
            i.effort_seen.clear();
            i.unread.clear();
        }
        if drv.steers_mid_turn() {
            i.unread.push(drained.clone());
        }
        i.turn_msgs.clear();
        i.state = State::Starting;
        i.meta.turn_by = turn_source(&drained).into();
        i.meta.unreflected = !i.meta.operator.is_empty();
        declined = std::mem::take(&mut i.pending);
        for q in &said {
            i.add_entry(Entry {
                kind: EntryKind::User,
                text: q.text.clone(),
                images: q.images.clone(),
                from: user_from(&q.from),
                ..Default::default()
            });
        }
        i.activity = "Starting".into();
        i.turn_from = GoTime::now();
        i.err.clear();
        i.meta.resume_at = GoTime::zero();
        old = old_proc;
        running = is_running;
        send_text = send;
        send_imgs = all_imgs;
        msgs = drained;
    }

    if let Some(old) = old {
        old.stop();
    }
    a.changed();
    if !running {
        match a.drv().launch(a) {
            Ok(p) => {
                let need_save = {
                    let mut i = a.mu.lock();
                    i.p = Some(p);
                    if !i.meta.launched {
                        i.meta.launched = true;
                        true
                    } else {
                        false
                    }
                };
                if need_save {
                    if let Some(h) = &hub {
                        let h = h.clone();
                        std::thread::spawn(move || h.save());
                    }
                }
            }
            Err(e) => {
                a.fail(&e.to_string());
                return;
            }
        }
    }
    if !declined.is_empty() {
        let reason = decline_reason(&msgs);
        for p in &declined {
            if let Some(decide) = &p.decide {
                decide(false);
            } else {
                a.drv().answer(a, p, false, false, &BTreeMap::new(), &reason);
            }
        }
    }
    {
        let mut i = a.mu.lock();
        i.state = State::Working;
        i.activity = "Thinking".into();
        i.station = "Think".into();
    }
    a.changed();
    if let Err(e) = a.drv().send(a, &send_text, &send_imgs) {
        a.fail(&e.to_string());
        return;
    }
    flush(a);
}

fn wake_host(a: &Arc<Agent>) {
    let on = a.meta().host;
    if on.is_empty() {
        return;
    }
    if let Some(h) = a.hub() {
        if h.hosts().suspended(&on) {
            std::thread::spawn(move || h.hosts().wake_idle(&on));
        }
    }
}

/// Go `Agent.noteOrigins`.
pub fn note_origins(i: &mut AgentInner, said: &[Queued], send: &str) {
    if said.is_empty() {
        return;
    }
    let mut bare = i.meta.clone();
    bare.origins.clear();
    let mut add = BTreeMap::new();
    let mut keep = |text: &str, from: String| {
        let d = message_origin(&bare, text);
        let derived = if d.is_empty() { "user" } else { d.as_str() };
        if derived != from {
            add.insert(text.to_string(), from);
        }
    };
    let mut from = user_from(&said[0].from);
    for q in said {
        if user_from(&q.from) != from {
            from = "user".into();
        }
        keep(&q.text, user_from(&q.from));
    }
    if said.len() > 1 || send != said[0].text {
        keep(send, from);
    }
    for (k, v) in add {
        i.meta.origins.insert(k, v);
    }
}

/// Go `declineReason`.
pub fn decline_reason(msgs: &[Queued]) -> String {
    let mut user = Vec::new();
    let mut disp = Vec::new();
    for q in msgs {
        if q.text.is_empty() {
            continue;
        }
        if q.from == "dispatcher" {
            disp.push(q.text.as_str());
        } else {
            user.push(q.text.as_str());
        }
    }
    let mut b = String::new();
    if !user.is_empty() {
        b.push_str("The user declined this. To tell you how to proceed, the user said:\n");
        b.push_str(&user.join("\n\n"));
    } else {
        b.push_str("Switchboard's dispatcher, an agent and not the user, declined this.");
    }
    if !disp.is_empty() {
        b.push_str("\n\nTo tell you how to proceed, the dispatcher said:\n");
        b.push_str(&disp.join("\n\n"));
    }
    b
}
