//! Server-side widget SDK (port of the Go `caution` root package + `caution/native`).
//!
//! See `API.md` in this crate for the Go → Rust mapping and the threading model.

mod assets;
mod client;
mod conn;
mod filedrop;
mod gojson;
pub mod http;
mod measure;
mod menu;
mod metrics;
mod node;
mod ops;
mod server;
mod session;
mod termgrid;
mod types;

pub mod native;
#[cfg(feature = "testing")]
pub mod testing;

pub use caution_gfx as gfx;
pub use caution_text as text;
pub use caution_wire as wire;

pub use assets::{bundle_hash, host_page, serve_assets, serve_client, serve_host_page, serve_terminal, serve_wasm};
pub use conn::{mem_pair, Conn, MemConn};
pub use measure::measure_text;
pub use metrics::{metrics_comfortable, metrics_compact};
pub use node::*;
pub use server::{
    handler, resume_instance, serve, serve_conn, serve_handler, serve_listener, serve_opts, AppHandler, Authorize,
    Listener, Options,
};
pub use session::{Done, KeyRemover, MountFunc, Pinned, Session, SessionHandle};
pub use termgrid::{MouseKind, TermCursor, TermInput, TermMouse, TermRun};
pub use types::*;

#[cfg(test)]
mod tests;
