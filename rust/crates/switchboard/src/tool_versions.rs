//! Port of tool_versions.go: detecting MCP tool schema changes across Switchboard updates
//! and prepending updated schemas to the first message of a resumed Claude session.
//!
//! The pure helpers (`tool_hashes`, `changed_tools`, `tools_note`, `dispatcher_tools`,
//! `session_tools_for`) live in `sb-mcp` so MCP and the app share one schema source of truth.

use std::collections::BTreeMap;
use std::sync::Arc;

use sb_core::agent::Agent;
use sb_core::types::Meta;
use serde_json::Value;

pub use sb_mcp::args::{changed_tools, tool_hashes, tools_note};
pub use sb_mcp::defs::{dispatcher_tools, session_tools, TOOLS_NOTE_PREFIX};

/// Go's `sessionToolsFor(m Meta)`.
pub fn session_tools_for(m: &Meta) -> Vec<Value> {
    let browser = sb_browser::browser_allowed(&m.host, m.cloud.is_some());
    let operator = !m.operator.is_empty();
    sb_mcp::defs::session_tools_for(browser, operator)
}

/// Go's `(a *Agent) switchboardTools()`.
pub fn switchboard_tools(a: &Arc<Agent>) -> Option<Vec<Value>> {
    let hub = a.hub()?;
    let m = a.meta();
    if !m.provider.is_empty() && m.provider != "claude" {
        return None;
    }
    if Arc::ptr_eq(a, &hub.dispatcher) {
        Some(dispatcher_tools())
    } else {
        Some(session_tools_for(&m))
    }
}

/// Go's `(a *Agent) noteToolChanges() bool`: called with `a.mu` NOT held (takes `a.mu`).
/// If the session was already launched and any tool schema changed (or `meta.tools` was
/// never recorded before), appends a `[switchboard]` schema note to `a.note`.
/// Records the current tool hashes in `a.meta.tools` and returns whether they changed.
pub fn note_tool_changes(a: &Arc<Agent>) -> bool {
    let Some(defs) = switchboard_tools(a) else {
        return false;
    };
    let mut i = a.mu.lock();
    if i.meta.launched {
        let before: Option<&BTreeMap<String, String>> = if i.meta.tools.is_empty() { None } else { Some(&i.meta.tools) };
        let changed = changed_tools(before, &defs);
        if !changed.is_empty() {
            let mut note = tools_note(&changed);
            if !i.note.is_empty() {
                note = format!("{}\n\n{note}", i.note);
            }
            i.note = note;
        }
    }
    let now = tool_hashes(&defs);
    if i.meta.tools == now {
        return false;
    }
    i.meta.tools = now;
    true
}

/// Helper mirroring the `a.note` prepending in agent.go's `deliver` on launch.
pub fn prepare_first_send(a: &Arc<Agent>, text: &str) -> (String, bool) {
    let moved = note_tool_changes(a);
    let mut i = a.mu.lock();
    let send = if !i.note.is_empty() {
        let n = std::mem::take(&mut i.note);
        format!("{n}\n\n{text}")
    } else {
        text.to_string()
    };
    (send, moved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sb_core::hub::Hub;

    fn stub_agent() -> (Arc<Hub>, Arc<Agent>) {
        let h = Hub::new(BTreeMap::new(), "");
        let a = Agent::new(
            Arc::downgrade(&h),
            Meta { id: "s1".into(), title: "arthur".into(), cwd: "/tmp".into(), ..Default::default() },
        );
        h.mu.lock().agents.push(a.clone());
        (h, a)
    }

    #[test]
    fn a_session_resumed_after_an_update_hears_which_tools_changed() {
        let (_h, a) = stub_agent();
        let mut before = tool_hashes(&session_tools_for(&a.snapshot().meta));
        before.insert("show_widget".into(), "mostly-harmless".into());
        {
            let mut i = a.mu.lock();
            i.meta.launched = true;
            i.meta.tools = before;
        }

        let (got, moved) = prepare_first_send(&a, "Where is my towel?");
        assert!(moved);
        assert!(
            got.starts_with("[switchboard] Switchboard was updated") && got.ends_with("Where is my towel?"),
            "the first message after the update was {got:?}"
        );
        assert!(
            got.contains("mcp__switchboard__show_widget: ") && got.contains(r#""image""#),
            "the note does not carry show_widget's new schema"
        );
        assert!(!got.contains("mcp__switchboard__annotate: "), "the note lists annotate, which did not change");
        let now = a.snapshot().meta.tools;
        assert_eq!(now, tool_hashes(&session_tools_for(&a.snapshot().meta)), "the session still remembers {now:?}");

        let (got2, moved2) = prepare_first_send(&a, "And the Babel fish?");
        assert!(!moved2);
        assert_eq!(got2, "And the Babel fish?", "the second launch was told again: {got2:?}");
    }

    #[test]
    fn a_first_launch_and_an_unchanged_resume_hear_nothing_about_tools() {
        let (_h, a) = stub_agent();
        let (got, moved) = prepare_first_send(&a, "Forty-two");
        assert!(moved);
        assert_eq!(got, "Forty-two", "a first launch was sent {got:?}");
        assert_eq!(
            a.snapshot().meta.tools,
            tool_hashes(&session_tools_for(&a.snapshot().meta)),
            "the first launch did not record its tools"
        );
    }

    #[test]
    fn the_dispatcher_from_before_tool_versions_gets_every_schema_once() {
        let h = Hub::new(BTreeMap::new(), "");
        let disp = h.dispatcher.clone();
        disp.mu.lock().meta.launched = true;

        let (got, moved) = prepare_first_send(&disp, "Show me the screenshot");
        assert!(moved);
        for name in ["show_widget", "list_sessions", "session_changes"] {
            assert!(
                got.contains(&format!("mcp__switchboard__{name}: ")),
                "the dispatcher's note leaves out {name}"
            );
        }
        assert!(!got.contains("mcp__switchboard__annotate: "), "the dispatcher was sent a session-only tool");
    }
}
