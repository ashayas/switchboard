//! sb-drivers: the claude, codex and gemini drivers, cloud hand-off and
//! session hand-off (claude.go, codex.go, gemini.go, cloud.go,
//! cloud_claude.go, handoff.go). See SB-PLAN.md at the repo root.

pub mod claude;
pub mod cloud;
pub mod cloud_hub;
pub mod codex;
pub mod driver;
pub mod gemini;
pub mod handoff;
pub mod lifecycle;
pub mod local_host;
pub mod rpc;
pub mod session;
pub mod shim;
pub mod terminal;
pub mod util;

pub use driver::{ClaudeDriver, CodexDriver, DriverHooks, Factory, GeminiDriver};

#[cfg(test)]
mod claude_tests;
/// An in-memory Session for tests and the smoke example. Not for app use.
#[doc(hidden)]
pub mod testkit;
