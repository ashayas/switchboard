//! The fixed tables of the scripting API: limits, budgets, events, filters and
//! their human names (Go `scripts.go`, `scripts_more.go`, `scripts_repo.go`).

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Duration;

pub const SCRIPT_INIT: &str = "init.clj";
pub const SCRIPT_DIR: &str = "scripts";
pub const SCRIPT_MAX_BYTES: usize = 64 << 10;
pub const SCRIPT_MAX_FILES: usize = 32;
pub const SCRIPT_FAILS_OFF: u32 = 3;
pub const SCRIPT_WAIT: Duration = Duration::from_secs(2);
pub const SCRIPT_LOAD_TIME: Duration = Duration::from_secs(2);
pub const SCRIPT_MAX_PARKED: usize = 16;
/// Go `uiStartsToDrop` (ui_boot.go): quick quits before scripts turn themselves off.
pub const STARTS_TO_DROP: i64 = 2;

pub const SCRIPT_STORE_FILE: &str = "script-state.json";
pub const SCRIPT_STORE_KEYS: usize = 500;
pub const SCRIPT_STORE_VAL: usize = 8 << 10;
pub const AWAIT_DEFAULT: Duration = Duration::from_secs(3600);
pub const AWAIT_MAX: Duration = Duration::from_secs(4 * 3600);

pub const EVERY_MIN: Duration = Duration::from_secs(10);
pub const AFTER_MAX: Duration = Duration::from_secs(24 * 3600);
pub const AFTER_PENDING: i64 = 100;
pub const FILTER_UI_WAIT: Duration = Duration::from_millis(150);

pub const SCRIPT_SLOT_TYPE: &str = "sb.script";
pub const SLOT_WAIT: Duration = Duration::from_millis(150);
pub const SCRIPT_UI_NAME: &str = "scripts";

pub const REPO_SCRIPT_FILE: &str = ".switchboard.clj";

pub const SCRIPTS_OFF_NOTE: &str =
    "Scripts are off because Switchboard quit twice right after starting. Fix the script, then press Reload.";
pub const SCRIPTS_SKIPPED_NOTE: &str =
    "Scripts are off because you held Shift at startup. Press Reload to turn them on.";

/// Go `scriptBudget`: steps and wall time for one call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub steps: i64,
    pub time: Duration,
}

pub const BUDGET_LOAD: Budget = Budget { steps: 2_000_000, time: SCRIPT_LOAD_TIME };
pub const BUDGET_HANDLER: Budget = Budget { steps: 1_000_000, time: Duration::from_secs(1) };
pub const BUDGET_FILTER: Budget = Budget { steps: 200_000, time: Duration::from_millis(50) };
pub const BUDGET_BADGE: Budget = Budget { steps: 50_000, time: Duration::from_millis(20) };
pub const BUDGET_SLOT: Budget = Budget { steps: 200_000, time: Duration::from_millis(50) };

fn table(rows: &[(&'static str, &'static str)]) -> BTreeMap<&'static str, &'static str> {
    rows.iter().copied().collect()
}

/// Go `scriptEvents`: the `sb/on` events and what they carry.
pub static SCRIPT_EVENTS: LazyLock<BTreeMap<&'static str, &'static str>> = LazyLock::new(|| {
    table(&[
        ("turn-end", "a session finished its turn, failed or stopped with an error; :session and :outcome (:done, :failed or :error)"),
        ("needs-you", "a session asks a question or wants permission; :session"),
        ("session-added", "a session was added to the wall; :session"),
        ("state-changed", "a session's state changed; :session, :from and :to"),
        ("goal-done", "a goal was marked done; :goal and :by-user"),
        ("goal-reopened", "a done goal was reopened; :goal and :by-user"),
        ("goal-removed", "a goal and its sessions were removed; :goal and :by-user"),
        ("host-down", "a host went offline; :host"),
        ("host-up", "a host came back; :host"),
        ("overloaded", "a machine became overloaded; :host (\"\" for this one) and :message"),
        ("recovered", "a machine recovered from overload; :host and :message"),
        ("limit-hit", "a session hit its usage limit; :session and :resumes-at"),
        ("limit-reset", "a session is resuming after its usage limit reset; :session"),
        ("sub-started", "a session started a subagent or background task; :session, :kind and :desc"),
        ("sub-finished", "a session's subagent or background task finished; :session, :kind and :desc"),
        ("session-ending", "a session is being stopped, archived or removed; :session and :reason"),
    ])
});

/// Go `scriptFilters`: the `sb/before` filters and what they get.
pub static SCRIPT_FILTERS: LazyLock<BTreeMap<&'static str, &'static str>> = LazyLock::new(|| {
    table(&[
        ("start-session", "before a session starts, from the dispatcher, the new-session bar or sb/start!"),
        ("permission-request", "before a session's permission prompt shows; {:session :tool :summary :input}; return (sb/deny \"why\") to refuse it for the user, anything else lets it ask. A script cannot allow a prompt"),
        ("report", "before a line about a dispatcher or script session is sent to the dispatcher; {:session :text}; return a string to reword it or (sb/deny) to drop it"),
        ("notify", "before a system notification; {:session :event :title :body}, :event is :need, :done or :fail; change :title or :body, or (sb/deny) to drop it"),
        ("send-message", "before a message from you or the dispatcher reaches a session; {:session :from :text}, :from is :user or :dispatcher; return a string or {:text ...} to rewrite it. The feed marks a rewritten message and keeps the original one click away"),
        ("pr-draft", "after a session drafts a commit message and pull request; {:session :title :body :commit}; change any of the three"),
        ("finish", "before a finish step runs; {:session :step :files}, :step is :commit, :push, :open-pr or :merge, :files the uncommitted files; (sb/deny \"why\") stops it with that message"),
        ("pick-sprite", "when a busy animation is picked for a session's turn; {:session :sprite :sprites}; return {:sprite name} with a name from :sprites"),
    ])
});

/// Go `startWritable`: the request fields a `:start-session` filter may change.
pub const START_WRITABLE: [&str; 5] = ["operator", "host", "account", "goal", "title"];

pub static HUMAN_EVENTS: LazyLock<BTreeMap<&'static str, &'static str>> = LazyLock::new(|| {
    table(&[
        ("turn-end", "When a session finishes"),
        ("needs-you", "When a session needs you"),
        ("session-added", "When a session is added"),
        ("state-changed", "When a session changes state"),
        ("goal-done", "When a goal is done"),
        ("goal-reopened", "When a goal is reopened"),
        ("goal-removed", "When a goal is removed"),
        ("host-down", "When a host goes offline"),
        ("host-up", "When a host is back"),
        ("overloaded", "When a machine is overloaded"),
        ("recovered", "When a machine recovers"),
        ("limit-hit", "When a session hits a limit"),
        ("limit-reset", "When a limit resets"),
        ("sub-started", "When a helper task starts"),
        ("sub-finished", "When a helper task finishes"),
        ("session-ending", "When a session ends"),
    ])
});

pub static HUMAN_FILTERS: LazyLock<BTreeMap<&'static str, &'static str>> = LazyLock::new(|| {
    table(&[
        ("start-session", "Before a session starts"),
        ("permission-request", "Before a permission request"),
        ("report", "Before the dispatcher gets an update"),
        ("notify", "Before a notification"),
        ("send-message", "Before a message is sent"),
        ("pr-draft", "Pull request text"),
        ("finish", "Before a commit, push or merge"),
        ("pick-sprite", "Busy animation"),
    ])
});

/// Go `uiSlotNames` (ui_slots.go): slot keys and how a person names them.
pub static UI_SLOT_NAMES: LazyLock<BTreeMap<&'static str, &'static str>> = LazyLock::new(|| {
    table(&[("header", "header"), ("board", "board"), ("tile", "tile"), ("railRow", "rail row"), ("empty", "empty screen")])
});

/// Go `badgeTones`.
pub static BADGE_TONES: LazyLock<BTreeMap<&'static str, &'static str>> =
    LazyLock::new(|| table(&[("info", "$inkFaint"), ("good", "$stReady"), ("warn", "$stNeed"), ("bad", "$stFail")]));

/// Go `filterSpec`: what a filter may change and whether it may refuse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterSpec {
    pub writable: &'static [&'static str],
    pub deny: bool,
}

/// Go `filterSpecs` (every filter but `:start-session`, which has its own rules).
pub static FILTER_SPECS: LazyLock<BTreeMap<&'static str, FilterSpec>> = LazyLock::new(|| {
    BTreeMap::from([
        ("permission-request", FilterSpec { writable: &[], deny: true }),
        ("report", FilterSpec { writable: &["text"], deny: true }),
        ("notify", FilterSpec { writable: &["title", "body"], deny: true }),
        ("send-message", FilterSpec { writable: &["text"], deny: false }),
        ("pr-draft", FilterSpec { writable: &["title", "body", "commit"], deny: false }),
        ("finish", FilterSpec { writable: &[], deny: true }),
        ("pick-sprite", FilterSpec { writable: &["sprite"], deny: false }),
    ])
});

/// Go `repoAllowed`: the only `sb/` functions a repo script may call.
pub const REPO_ALLOWED: [&str; 16] = [
    "sb/sessions", "sb/session", "sb/target", "sb/defcommand", "sb/badge", "sb/before", "sb/deny", "sb/toast!", "sb/log",
    "println", "sb/get", "sb/put!", "sb/once", "sb/hour", "sb/usd", "sb/basename",
];

/// Go `repoFilters`: the filters a repo script may register.
pub const REPO_FILTERS: [&str; 4] = ["permission-request", "finish", "pr-draft", "start-session"];

/// Go `commandName`.
pub static COMMAND_NAME: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^[a-z][a-z0-9-]{0,31}$").unwrap());

/// Go `keywordList`: `:a, :b, :c` sorted.
pub fn keyword_list(m: &BTreeMap<&'static str, &'static str>) -> String {
    m.keys().map(|k| format!(":{k}")).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_event_and_filter_has_a_human_name() {
        assert_eq!(SCRIPT_EVENTS.len(), 16);
        assert_eq!(SCRIPT_FILTERS.len(), 8);
        for k in SCRIPT_EVENTS.keys() {
            assert!(HUMAN_EVENTS.contains_key(k), "{k}");
        }
        for k in SCRIPT_FILTERS.keys() {
            assert!(HUMAN_FILTERS.contains_key(k), "{k}");
            assert!(*k == "start-session" || FILTER_SPECS.contains_key(k), "{k}");
        }
        for k in REPO_FILTERS {
            assert!(SCRIPT_FILTERS.contains_key(k));
        }
    }

    #[test]
    fn budgets_match_go() {
        assert_eq!(BUDGET_LOAD, Budget { steps: 2_000_000, time: Duration::from_secs(2) });
        assert_eq!(BUDGET_HANDLER.steps, 1_000_000);
        assert_eq!(BUDGET_FILTER.time, Duration::from_millis(50));
        assert_eq!(BUDGET_BADGE, Budget { steps: 50_000, time: Duration::from_millis(20) });
        assert_eq!(BUDGET_SLOT, BUDGET_FILTER);
        assert_eq!(SCRIPT_MAX_BYTES, 65536);
    }

    #[test]
    fn keyword_lists_are_sorted() {
        assert_eq!(
            keyword_list(&SCRIPT_FILTERS),
            ":finish, :notify, :permission-request, :pick-sprite, :pr-draft, :report, :send-message, :start-session"
        );
    }

    #[test]
    fn command_names() {
        for ok in ["a", "standup", "hello-2", "x1"] {
            assert!(COMMAND_NAME.is_match(ok), "{ok}");
        }
        for bad in ["", "Hello", "1a", "-a", "a_b", &"a".repeat(33)] {
            assert!(!COMMAND_NAME.is_match(bad), "{bad}");
        }
    }
}
