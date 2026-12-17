//! tell_dispatcher.go: the `message_dispatcher` session tool and peer message
//! ingestion from Claude Code.

use crate::args::missing_args;
use crate::defs::{tell_tool_def, TELL_TOOL};
use crate::dispatcher_host::dispatcher_host;
use crate::text::go_quote;
use sb_core::agent::Agent;
use sb_core::traits::HostState;
use sb_core::types::{Entry, EntryKind};
use serde_json::{Map, Value};
use std::sync::Arc;

pub const SESSION_ORIGIN: &str = "session:";

/// Go `fromSession`.
pub fn from_session(name: &str, text: &str) -> String {
    format!("Message from session {name}, not typed by the user:\n\n{text}")
}

/// Queues a message on an agent (port of `Agent.Queue` for tell_dispatcher / send_message).
/// Returns `(held, blocking_prompt)`.
pub(crate) fn queue_on_agent(
    a: &Arc<Agent>,
    text: &str,
    from: &str,
    deny_pending: bool,
) -> (bool, Option<Arc<sb_core::types::Pending>>) {
    let mut i = a.mu.lock();
    if let Some(p) = i.blocking_prompt(deny_pending) {
        i.enqueue(text, from);
        drop(i);
        a.changed();
        return (true, Some(p));
    }
    if (i.busy() && !i.steerable(a)) || i.editing > 0 || i.waits_for_host(a) || i.stop_asked || i.setting_up {
        i.enqueue(text, from);
        drop(i);
        a.changed();
        return (true, None);
    }
    (false, None)
}

/// Go `Agent.TellDispatcher`.
pub fn tell_dispatcher(a: &Arc<Agent>, args: &Map<String, Value>) -> Result<String, String> {
    missing_args(&[tell_tool_def()], TELL_TOOL, args)?;
    let Some(text) = args.get("text").and_then(Value::as_str) else {
        return Err("text must be a string, so nothing was sent".into());
    };
    let Some(hub) = a.hub() else {
        return Err("session has no hub".into());
    };
    let m = a.snapshot().meta;
    let d = hub.dispatcher.clone();
    let from = format!("{SESSION_ORIGIN}{}", m.title);
    let msg = from_session(&format!("{} (id {})", go_quote(&m.title), m.id), text.trim());
    let (held, _) = queue_on_agent(&d, &msg, &from, false);
    if held {
        let on = dispatcher_host(&hub);
        if !on.is_empty() && hub.hosts().host_state(&on) != HostState::Connected {
            return Ok(format!(
                "Queued: the dispatcher runs on {on}, which is unreachable right now. It gets the message when the host is back."
            ));
        }
        return Ok("Queued: the dispatcher gets the message when it is free.".into());
    }
    std::thread::spawn(move || d.send_from(&msg, &from));
    Ok("Sent to the dispatcher.".into())
}

/// Go `claudePeerMessage`: records a cross-session peer message arriving on
/// Claude Code's event stream. Called with `a.mu` held (matching Go).
pub fn claude_peer_message(a: &Arc<Agent>, inner: &mut sb_core::agent::AgentInner, m: &Map<String, Value>) -> bool {
    let Some(origin) = m.get("origin").and_then(Value::as_object) else {
        return false;
    };
    if origin.get("kind").and_then(Value::as_str) != Some("peer") {
        return false;
    }
    let mut name = origin.get("name").and_then(Value::as_str).unwrap_or_default();
    let body = origin.get("body").and_then(Value::as_str).unwrap_or_default();
    let is_disp = a.hub().is_some_and(|h| Arc::ptr_eq(&h.dispatcher, a));
    if !is_disp || body.trim().is_empty() {
        return true;
    }
    if name.is_empty() {
        name = origin.get("from").and_then(Value::as_str).unwrap_or_default();
    }
    inner.add_entry(Entry {
        kind: EntryKind::User,
        text: from_session(name, body),
        from: format!("{SESSION_ORIGIN}{name}"),
        ..Default::default()
    });
    if !inner.replaying && inner.meta.turn_by == "background" {
        inner.meta.turn_by = "session".into();
    }
    true
}
