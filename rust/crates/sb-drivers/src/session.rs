//! The agent operations the drivers' event handlers call, with the agent
//! lock held. In Go these are `*Agent` methods (agent.go and friends) plus
//! a few helpers from files other workers own (usage.go, editdiff.go,
//! compact.go, widget_agent.go, tell_dispatcher.go, limit.go, attach.go).
//!
//! The drivers' parsing logic is written against this trait so it can be
//! ported and tested before sb-core lands; the app implements it for
//! sb-core's locked agent state, forwarding to the owners' functions.

use crate::shim::{Entry, Image, Pending, State, Sub};
use serde_json::Value;

pub trait Session {
    // --- plain state ---
    fn state(&self) -> State;
    fn set_state(&mut self, st: State);
    fn activity(&self) -> &str;
    fn set_activity(&mut self, act: &str);
    /// a.replaying: history replay is running, so no live side effects.
    fn replaying(&self) -> bool;
    fn set_replaying(&mut self, on: bool);
    /// a.liveReplay.
    fn live_replay(&self) -> bool;
    /// a == a.hub.Dispatcher.
    fn is_dispatcher(&self) -> bool;
    fn effort_seen(&self) -> &str;
    fn set_effort_seen(&mut self, effort: &str);
    /// Sets a.procCost = c and a.Cost = a.costBase + c.
    fn set_proc_cost(&mut self, c: f64);
    /// a.lastAt = at (replay timestamps, unix nanos).
    fn set_last_at(&mut self, at: i128);
    /// Stamps entries from index `from` on with a.lastAt (replay).
    fn stamp_entries_from(&mut self, from: usize);
    /// Stamps entries from index `from` on with `at` (cloud replay).
    fn stamp_entries_at(&mut self, from: usize, at: i128);
    fn entries_len(&self) -> usize;

    // --- agent.go methods ---
    fn adopt_session(&mut self, id: &str);
    fn wake(&mut self);
    fn live(&mut self);
    fn think(&mut self);
    fn say(&mut self, text: &str);
    fn add_entry(&mut self, e: Entry) -> usize;
    fn clear_conversation(&mut self);
    fn tool_start(&mut self, id: &str, name: &str, summary: &str, station: &str);
    fn tool_end(&mut self, id: &str, detail: &str, failed: bool) -> bool;
    /// The entry a.toolIdx[id] points at.
    fn tool_entry(&mut self, id: &str) -> Option<&mut Entry>;
    fn has_tool(&self, id: &str) -> bool;
    fn shell_command(&mut self, id: &str, cmd: &str);
    fn consumed(&mut self) -> bool;
    fn ask(&mut self, p: Pending);
    fn turn_end(&mut self, err_text: &str);
    /// a.waitLimit(text, at), at in unix seconds.
    fn wait_limit(&mut self, text: &str, at: i64);
    fn settle(&mut self);

    // --- subagents / background tasks (a.subs, a.subOrder) ---
    fn sub(&mut self, id: &str) -> Option<&mut Sub>;
    /// Inserts a new sub (stamping Start with now) and appends it to subOrder.
    fn add_sub(&mut self, s: Sub);
    fn drop_sub(&mut self, id: &str);
    fn sub_ids(&self) -> Vec<String>;
    /// hub.scripts.event("sub-started", ...).
    fn sub_started_event(&mut self, kind: &str, desc: &str);
    /// hub.changesSoon(a).
    fn changes_soon(&mut self);

    // --- other workers' helpers ---
    /// usage.go claudeContext(a, msg).
    fn claude_context(&mut self, msg: &Value);
    /// usage.go claudeWindow(a, m).
    fn claude_window(&mut self, m: &Value);
    /// usage.go claudeLimits(a.hub, accountKey(a.Meta), m).
    fn claude_limits(&mut self, m: &Value);
    /// usage.go codexContext(a, params).
    fn codex_context(&mut self, params: &Value) -> bool;
    /// limit.go limitResumeAt(text, clock()) as unix seconds.
    fn limit_resume_at(&self, text: &str) -> Option<i64>;
    /// compact.go claudeCompacted(a, m).
    fn claude_compacted(&mut self, m: &Value) -> bool;
    /// tell_dispatcher.go claudePeerMessage(a, m).
    fn claude_peer_message(&mut self, m: &Value) -> bool;
    /// widget_agent.go: a.widgetUse / a.widgetResult / a.replayWidgetReplies.
    fn widget_use(&mut self, id: &str, input: &Value);
    fn widget_result(&mut self, id: &str, text: &str, is_err: bool) -> bool;
    fn replay_widget_replies(&mut self, text: &str) -> String;
    /// a.setDiff(id, claudeEditDiff(name, input)).
    fn set_edit_diff(&mut self, id: &str, name: &str, input: &Value);
    /// a.setDiff(id, claudePatchDiff(toolResult)).
    fn set_patch_diff(&mut self, id: &str, tool_result: &Value);
    /// a.setDiff(id, codexChangeDiffs(changes)); false when there were none.
    fn set_codex_diffs(&mut self, id: &str, changes: &[Value]) -> bool;
    /// a.setDiff(id, geminiDiffs(update)).
    fn set_gemini_diffs(&mut self, id: &str, update: &Value);
    /// attach.go newImage("", data).
    fn new_image(&self, data: Vec<u8>) -> Option<Image>;
    /// Writes a line to the agent's process (go p.writeJSON(v)); no-op when none.
    fn write_proc(&mut self, v: Value);
}
