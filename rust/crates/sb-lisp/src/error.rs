//! Errors (Go's `*Error`, `*BudgetError` and plain `error` values).

use std::fmt;

use crate::value::{Pos, Value};

/// A Lisp error with a position, a call trace and optional `ex-info` data.
#[derive(Clone, Debug, Default)]
pub struct LispError {
    pub msg: String,
    pub pos: Pos,
    pub trace: Vec<Pos>,
    pub data: Value,
}

impl LispError {
    pub fn new(msg: impl Into<String>) -> LispError {
        LispError { msg: msg.into(), ..Default::default() }
    }
    pub fn at(msg: impl Into<String>, pos: Pos) -> LispError {
        LispError { msg: msg.into(), pos, ..Default::default() }
    }
}

impl fmt::Display for LispError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.pos.file.is_empty() && self.pos.line == 0 {
            return f.write_str(&self.msg);
        }
        write!(f, "{}: {}", self.pos, self.msg)
    }
}

impl std::error::Error for LispError {}

/// A step or time budget ran out. `try` never catches these.
#[derive(Clone, Debug)]
pub struct BudgetError {
    pub msg: String,
}

impl fmt::Display for BudgetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for BudgetError {}

/// Every error the interpreter produces or a builtin may return.
///
/// `Other` is Go's plain `fmt.Errorf` error: when it crosses a call it becomes a
/// [`LispError`] at the call position, exactly like Go's `errAt`.
#[derive(Clone, Debug)]
pub enum Error {
    Lisp(LispError),
    Budget(BudgetError),
    Other(String),
}

impl Error {
    pub fn msg(m: impl Into<String>) -> Error {
        Error::Other(m.into())
    }
    pub fn budget(m: impl Into<String>) -> Error {
        Error::Budget(BudgetError { msg: m.into() })
    }
    /// Go's `errors.As(err, &le)`.
    pub fn as_lisp(&self) -> Option<&LispError> {
        match self {
            Error::Lisp(le) => Some(le),
            _ => None,
        }
    }
    pub fn into_lisp(self) -> Option<LispError> {
        match self {
            Error::Lisp(le) => Some(le),
            _ => None,
        }
    }
    /// True for budget stops (Go's `isBudget`).
    pub fn is_budget(&self) -> bool {
        match self {
            Error::Budget(_) => true,
            Error::Lisp(le) => le.msg.starts_with("stopped after"),
            Error::Other(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Lisp(e) => e.fmt(f),
            Error::Budget(e) => e.fmt(f),
            Error::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {}

impl From<LispError> for Error {
    fn from(e: LispError) -> Self {
        Error::Lisp(e)
    }
}
impl From<BudgetError> for Error {
    fn from(e: BudgetError) -> Self {
        Error::Budget(e)
    }
}
impl From<String> for Error {
    fn from(m: String) -> Self {
        Error::Other(m)
    }
}
impl From<&str> for Error {
    fn from(m: &str) -> Self {
        Error::Other(m.to_string())
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Go's `errAt`: give an error a position if it has none.
pub(crate) fn err_at(p: &Pos, err: Error) -> Error {
    match err {
        Error::Lisp(mut le) => {
            if le.pos.is_zero() {
                le.pos = p.clone();
            }
            Error::Lisp(le)
        }
        Error::Budget(be) => Error::Lisp(LispError::at(be.msg, p.clone())),
        Error::Other(m) => Error::Lisp(LispError::at(m, p.clone())),
    }
}
