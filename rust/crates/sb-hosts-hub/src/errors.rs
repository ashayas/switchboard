//! Go-style error wrapping (`fmt.Errorf("...: %w", err)`) and sentinel checks (`errors.Is`).
//!
//! [`wrap`] keeps the Go message (`"<what>: <cause>"`) as the `Display` text and the cause as
//! `source()`, so [`is_offline`] / [`is_deadline`] / [`is_no_helper`] can walk the chain the
//! way Go's `errors.Is` does.

use sb_hosts::HostError;
use std::fmt;

/// Go `fmt.Errorf("%s: %w", what, err)`.
#[derive(Debug)]
pub struct Wrapped {
    what: String,
    cause: anyhow::Error,
}

impl fmt::Display for Wrapped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.what, self.cause)
    }
}

impl std::error::Error for Wrapped {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.cause.as_ref())
    }
}

/// Wrap `cause` with `what` the way Go's `%w` does.
pub fn wrap(what: impl Into<String>, cause: impl Into<anyhow::Error>) -> anyhow::Error {
    anyhow::Error::new(Wrapped { what: what.into(), cause: cause.into() })
}

/// Go `errNoHelper` (hostqueue.go): the process lives in a helper the host no longer runs.
/// Returned by [`crate::HostServices::end_without_helper`] / `old_helper` implementations;
/// cleanups that hit it wait for the host to reconnect instead of retrying on a timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the host does not run its helper, which holds the process")]
pub struct NoHelper;

fn host_errors(err: &anyhow::Error) -> impl Iterator<Item = &HostError> {
    err.chain().filter_map(|e| e.downcast_ref::<HostError>())
}

/// Go `errors.Is(err, host.ErrOffline)`.
pub fn is_offline(err: &anyhow::Error) -> bool {
    host_errors(err).any(HostError::is_offline)
        || err
            .chain()
            .any(|e| e.to_string().contains("host unreachable"))
}

/// Go `errors.Is(err, context.DeadlineExceeded)`.
pub fn is_deadline(err: &anyhow::Error) -> bool {
    host_errors(err).any(HostError::is_deadline_exceeded)
        || err
            .chain()
            .any(|e| e.to_string().contains("context deadline exceeded"))
}

/// Go `errors.Is(err, fs.ErrNotExist)`.
pub fn is_not_exist(err: &anyhow::Error) -> bool {
    host_errors(err).any(HostError::is_not_exist)
        || err.chain().filter_map(|e| e.downcast_ref::<std::io::Error>()).any(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// Go `errors.Is(err, hostd.ErrGone)`.
pub fn is_gone(err: &anyhow::Error) -> bool {
    host_errors(err).any(HostError::is_gone)
}

/// Go `errors.Is(err, errNoHelper)`.
pub fn is_no_helper(err: &anyhow::Error) -> bool {
    err.chain().any(|e| e.downcast_ref::<NoHelper>().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_errors_read_like_go_and_keep_their_cause() {
        let e = wrap("remove worktree /w", HostError::Offline);
        assert_eq!(e.to_string(), "remove worktree /w: host unreachable");
        assert!(is_offline(&e));
        assert!(!is_deadline(&e));
        let e = wrap("outer", wrap("inner", HostError::DeadlineExceeded));
        assert_eq!(e.to_string(), "outer: inner: context deadline exceeded");
        assert!(is_deadline(&e));
        let e = wrap("x", anyhow::Error::new(NoHelper));
        assert!(is_no_helper(&e));
        assert_eq!(NoHelper.to_string(), "the host does not run its helper, which holds the process");
        assert!(is_gone(&anyhow::Error::new(HostError::Gone)));
        assert!(is_not_exist(&anyhow::Error::new(HostError::NotExist("x".into()))));
        assert!(is_not_exist(&wrap("y", std::io::Error::from(std::io::ErrorKind::NotFound))));
        assert!(!is_offline(&anyhow::anyhow!("plain")));
    }
}
