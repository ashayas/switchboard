//! sb-core: the hub, agents and state.json of the Switchboard Rust port.
//! Read `crates/sb-core/ARCH.md` first. See SB-PLAN.md at the repo root.

// ---- core-A (foundation)
pub mod agent;
pub mod gojson;
pub mod hub;
pub mod hub_update;
pub mod notify;
pub mod proc;
pub mod sessionload;
pub mod signal;
pub mod stage;
pub mod state;
pub mod time;
pub mod traits;
pub mod types;

// ---- core-B
pub mod accounts;
pub mod caps;
pub mod effort;
pub mod idle_bean;
pub mod limits;
pub mod models;
pub mod notes;
pub mod operator;
pub mod presets;
pub mod providers;
pub mod reflect;
pub mod talk;
pub mod usage;

// ---- core-C
pub mod compact;
pub mod draft;
pub mod gallery;
pub mod paste;
pub mod place;
pub mod slash;
pub mod sprite;
pub mod stale_ask;
pub mod start_guard;
pub mod style;
pub mod ui_boot;
pub mod ui_data;
pub mod wake;
pub mod widget_agent;
pub mod window;

pub use agent::{Agent, AgentInner, Snapshot};
pub use hub::{Hub, HubInner};
pub use time::GoTime;
pub use types::*;
