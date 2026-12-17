//! sb-lisp: Rust port of Switchboard's small Clojure-like Lisp (`lisp/`).
//!
//! See `README.md` for the architecture and the Go-parity notes.

mod core;
mod error;
mod eval;
mod gore;
mod print;
mod read;
mod value;

pub use crate::core::{MAX_ITEMS, MAX_STRING};
pub use crate::error::{BudgetError, Error, LispError, Result};
pub use crate::eval::{special_forms, Interp, State};
pub use crate::print::{go_quote, pr, str_val};
pub use crate::read::{read, read_data};
pub use crate::value::{
    equal, seq_items, truthy, type_name, Atom, Builtin, BuiltinFn, Fn, Keyword, List, Lit, Map, Native, Pos, Regex,
    Set, Symbol, Value, Vector,
};

/// The `regex` crate, re-exported so hosts can build [`Regex`] values.
pub use regex;
