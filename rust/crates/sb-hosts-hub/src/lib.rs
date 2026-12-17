//! sb-hosts-hub: the hub-level host management of Switchboard (port of `hosts.go`,
//! `hostqueue.go`, `hostpath.go` and `transfer.go`).
//!
//! It sits above `sb-hosts` (transport), `sb-repo` and `sb-core`: [`Hosts`] holds the host
//! registry, applies `Settings::hosts`, follows connection state, queues work for hosts,
//! retries cleanups, and moves repositories between machines. The binary installs it on the
//! hub with `hub.install_hosts(...)` (it implements `sb_core::traits::HostsHub`). Read
//! README.md and INTERFACES.md.

pub mod adapter;
pub mod errors;
pub mod hosts;
pub mod interfaces;
pub mod path;
pub mod queue;
pub mod registry;
pub mod transfer;

#[cfg(test)]
mod testutil;

pub use errors::{is_deadline, is_gone, is_no_helper, is_not_exist, is_offline, wrap, NoHelper};
pub use hosts::{
    account_key, check_account, dropped_note, here_title, holds_slot, host_cap, host_label, idle_limit,
    quiet_limit, same_connection, short_path, ssh_test_opts, translate_folder, tune_host,
    wait_connected, wake_command, Hosts, HostsConfig, DEFAULT_ACCOUNT, DROP_BACKGROUND_NOTE, DROP_NOTE, HELPER_IDLE_KILL,
};
pub use interfaces::{HostFactory, HostServices, NoServices};
pub use path::{clean_local, clean_posix, clean_remote, go_rel, join_on, read_repo_pairs, real_path, rel_on, within_on};
pub use queue::{split_ref, worktree_of, HostJob};
pub use registry::{FailedHost, HostRegistry, MissingHost};
pub use transfer::{origin_without_secrets, upload_resumable, Bundle, Ops};
