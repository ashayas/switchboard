//! sb-mcp: Switchboard's MCP tool server. See SB-PLAN.md at the repo root.
//!
//! - [`server`]: the loopback HTTP JSON-RPC transport and per-launch tokens.
//! - [`hub`]: `HubMcp` (`sb_core::traits::McpServer` + full tool dispatch).
//! - [`defs`]: every tool definition and the prompts that mention them.
//! - [`args`]: argument checks, launch argv and tool-change notes.
//! - [`gojson`]: JSON bytes identical to Go's encoding/json.

pub mod args;
pub mod browser;
pub mod defs;
pub mod dispatcher_host;
pub mod gojson;
pub mod hub;
pub mod memory;
pub mod operator_tools;
pub mod server;
pub mod sprite;
pub mod tell_dispatcher;
pub mod text;
pub mod theme;
pub mod ui_tools;

pub use hub::{HubHooks, HubMcp};
pub use server::{CallCtx, Handler, Listener, McpServer, RemoteHosts, Response, SbHosts, SessionKey, ToolResult};
