//! Switchboard UI script schema, strict validation, and synchronous evaluation.
//!
//! [`parse`] and [`parse_node`] validate untrusted scripts. Ordinary serde decoding
//! deliberately ignores unknown structural fields, just like Go's json.Unmarshal.
mod binding;
mod schema;
mod validate;
mod wire;

pub use binding::{items, new_scope, number, Scope};
pub use schema::*;
pub use validate::{check_name, columns, parse, parse_node};

/// An evaluation or validation failure with Go-compatible display text.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct Error(pub String);
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests;
