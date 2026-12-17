//! Registrations (Go `scriptReg`), menu items (`scriptItem`) and their names.

use parking_lot::Mutex;
use sb_lisp::{Pos, Value};

use crate::defs::{HUMAN_EVENTS, HUMAN_FILTERS, UI_SLOT_NAMES};
use crate::util::{human_duration, key_hint, upper_first};

/// Go `scriptReg.describe` for any kind and name.
pub fn describe(kind: &str, name: &str) -> String {
    match kind {
        "command" => format!("command /{name}"),
        "key" => format!("key {name}"),
        "badge" => format!("badge :{name}"),
        "on" => format!("on :{name}"),
        "every" => format!("every {name}"),
        "slot" => format!("slot :{name}"),
        _ => format!("before :{name}"),
    }
}

/// Go `scriptReg.human`: how Settings names a registration.
pub fn human(kind: &str, name: &str) -> String {
    match kind {
        "command" => return format!("/{name} command"),
        "key" => return format!("{} shortcut", key_hint(name)),
        "badge" => return format!("{name} label on tiles"),
        "slot" => return format!("Custom {}", UI_SLOT_NAMES.get(name).copied().unwrap_or("")),
        "every" => return upper_first(&human_duration(name)),
        "on" => {
            if let Some(h) = HUMAN_EVENTS.get(name) {
                return h.to_string();
            }
        }
        "before" => {
            if let Some(h) = HUMAN_FILTERS.get(name) {
                return h.to_string();
            }
        }
        _ => {}
    }
    describe(kind, name)
}

/// The mutable counters of a registration.
#[derive(Clone, Debug, Default)]
pub struct RegStats {
    pub runs: u64,
    pub fails: u32,
    pub off: bool,
    pub last_err: String,
}

/// Go `scriptReg`: one thing a script registered.
pub struct ScriptReg {
    pub kind: String,
    pub name: String,
    pub label: String,
    pub args: Vec<String>,
    pub fun: Value,
    pub pos: Pos,
    pub(crate) stats: Mutex<RegStats>,
}

impl std::fmt::Debug for ScriptReg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ScriptReg({} at {})", self.describe(), self.where_())
    }
}

impl ScriptReg {
    pub fn new(kind: &str, name: &str, label: &str, fun: Value, pos: Pos) -> ScriptReg {
        ScriptReg {
            kind: kind.to_string(),
            name: name.to_string(),
            label: label.to_string(),
            args: Vec::new(),
            fun,
            pos,
            stats: Mutex::new(RegStats::default()),
        }
    }

    /// Go `where`: `file:line`.
    pub fn where_(&self) -> String {
        format!("{}:{}", self.pos.file, self.pos.line)
    }

    pub fn describe(&self) -> String {
        describe(&self.kind, &self.name)
    }

    pub fn human(&self) -> String {
        human(&self.kind, &self.name)
    }

    /// Go `muteKey`: `file|describe`, what Settings stores to mute it.
    pub fn mute_key(&self) -> String {
        format!("{}|{}", self.pos.file, self.describe())
    }

    pub fn stats(&self) -> RegStats {
        self.stats.lock().clone()
    }

    pub fn off(&self) -> bool {
        self.stats.lock().off
    }

    pub fn set_off(&self, off: bool) {
        self.stats.lock().off = off;
    }

    pub fn item(&self) -> ScriptItem {
        ScriptItem {
            kind: self.kind.clone(),
            name: self.name.clone(),
            label: self.label.clone(),
            where_: self.where_(),
            args: self.args.clone(),
        }
    }
}

/// Go `scriptItem`: what the menu, palette and key bindings see.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptItem {
    pub kind: String,
    pub name: String,
    pub label: String,
    pub where_: String,
    pub args: Vec<String>,
}

impl ScriptItem {
    pub fn describe(&self) -> String {
        describe(&self.kind, &self.name)
    }
}

/// Go `scriptChange`: a file that changed on disk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptChange {
    pub name: String,
    pub old: String,
    pub new: String,
}

/// Go `regInfo`: one row of Settings > Scripts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RegInfo {
    pub what: String,
    pub label: String,
    pub file: String,
    pub key: String,
    pub last_err: String,
    pub line: usize,
    pub runs: u64,
    pub off: bool,
    pub muted: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reg(kind: &str, name: &str) -> ScriptReg {
        ScriptReg::new(kind, name, "", Value::Nil, Pos::new("scripts/a.clj", 3, 1))
    }

    #[test]
    fn describe_every_kind() {
        assert_eq!(reg("command", "hi").describe(), "command /hi");
        assert_eq!(reg("key", "cmd+k").describe(), "key cmd+k");
        assert_eq!(reg("badge", "ctx").describe(), "badge :ctx");
        assert_eq!(reg("on", "turn-end").describe(), "on :turn-end");
        assert_eq!(reg("every", "1m0s").describe(), "every 1m0s");
        assert_eq!(reg("slot", "tile").describe(), "slot :tile");
        assert_eq!(reg("before", "notify").describe(), "before :notify");
    }

    #[test]
    fn human_names() {
        assert_eq!(reg("command", "hi").human(), "/hi command");
        assert_eq!(reg("badge", "ctx").human(), "ctx label on tiles");
        assert_eq!(reg("slot", "railRow").human(), "Custom rail row");
        assert_eq!(reg("every", "5m0s").human(), "Every 5 minutes");
        assert_eq!(reg("on", "turn-end").human(), "When a session finishes");
        assert_eq!(reg("before", "pr-draft").human(), "Pull request text");
        assert_eq!(reg("on", "nope").human(), "on :nope");
    }

    #[test]
    fn where_and_mute_key() {
        let r = reg("badge", "ctx");
        assert_eq!(r.where_(), "scripts/a.clj:3");
        assert_eq!(r.mute_key(), "scripts/a.clj|badge :ctx");
        assert_eq!(r.item().where_, "scripts/a.clj:3");
    }
}
