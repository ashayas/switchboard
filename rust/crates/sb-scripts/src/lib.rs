//! sb-scripts: Rust port of Switchboard's `sb/*` scripting runtime — the script
//! host and its runner, events (`sb/on`), filters (`sb/before`), commands, keys,
//! badges, timers, slots (`sb/defslot`), repo scripts (`.switchboard.clj`),
//! persistent script storage and the dispatcher's script tools.
//!
//! Start with [`ScriptHost`]; the host calls back into Switchboard only through
//! [`ScriptHub`] and [`ScriptView`] (see `INTERFACES.md`). `README.md`
//! describes the lifecycle, the budgets and the `sb-core` wiring.

mod builtins;
mod convert;
mod core_hub;
mod defs;
mod env;
mod filters;
mod hiccup;
mod hooks;
mod host;
mod interfaces;
mod keys;
mod reg;
mod repo;
mod slots;
mod start;
mod store;
mod tools;
mod util;

#[cfg(test)]
mod tests;

pub use convert::{as_denial, denial, event_value, map_of, map_str, script_name, storable, to_go, to_lisp, Denial, StartHandle};
pub use core_hub::CoreHub;
pub use defs::*;
pub use env::{RepoInfo, RepoScope, RepoScript, ScriptEnv};
pub use filters::filter_merge;
pub use hiccup::{hiccup, hiccup_props};
pub use hooks::json_to_lisp;
pub use host::{ScriptCall, ScriptFile, ScriptHost};
pub use interfaces::{ScriptHub, ScriptView, TileFlag, ViewInfo};
pub use keys::{key_taken, reserve_key, script_combo};
pub use reg::{describe, human, RegInfo, RegStats, ScriptChange, ScriptItem, ScriptReg};
pub use repo::{hello_script, next_script_name, ScriptStarter, SCRIPT_STARTERS};
pub use slots::{overlay_script_slots, script_slot_node, SlotOut};
pub use start::{filter_result, merge_unset, StartReq};
pub use store::ScriptStore;
pub use tools::{regs_in, regs_summary, regs_summary_all, script_file_name, script_guide, script_tool_defs, with_file, write_script};
pub use util::{
    allow_rate, camel, clip, go_duration, hash_text, human_duration, key_hint, one_line, parse_go_duration, phase_of, project_of,
    provider_of, script_origin, split_args, state_keyword,
};
