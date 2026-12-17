//! The switchboard binary's own code (main.go and the logic of the app-level Go files).
//! A library so tests and the UI phase can reach it; `main.rs` is a thin entry point.

pub mod app;
pub mod attach;
pub mod busy;
pub mod changelog;
pub mod container;
pub mod copy;
pub mod demo;
pub mod done;
pub mod files;
pub mod find;
pub mod flags;
pub mod gourl;
pub mod helper;
pub mod link;
pub mod links;
pub mod probe;
pub mod project;
pub mod recap;
pub mod report;
pub mod search;
pub mod seen;
pub mod serve;
pub mod shell;
pub mod shim;
pub mod summary;
pub mod tls;
pub mod tool_versions;
pub mod web;
pub mod wiring;

/// The build's version tag (hub_update.go `version`), "dev" unless the build sets it.
pub const VERSION: &str = match option_env!("SWITCHBOARD_VERSION") {
    Some(v) => v,
    None => "dev",
};
