//! sb-hosts: Rust port of Switchboard's host transport layer (`host/`).
//!
//! A [`Host`] is somewhere commands run and files live: this machine ([`Local`]), a machine
//! reached over OpenSSH ([`SSH`], also used for Codespaces and Coder workspaces), a Docker
//! container or dev container ([`Docker`]), or nowhere at all ([`Offline`]).
//! Host management (queues, paths, transfers) lives in `sb-hosts-hub`; see `README.md`.

pub mod docker;
pub mod local;
pub mod offline;
pub mod quote;
pub mod redact;
pub mod ssh;
pub mod sysproc;
pub mod types;

pub use docker::{
    docker_check_every, set_docker_check_every, Docker, DEFAULT_DOCKER_CHECK_EVERY,
};
pub use local::{read_lines, start_pipe, Local, Pipe, Tail, MAX_LINE};
pub use offline::Offline;
pub use quote::{
    env_file, exec_line, join, line, login_env, quote, sh_join, sh_quote, sh_script, valid_name,
    wrap,
};
pub use redact::redact;
pub use ssh::{
    control_dir, direct_default, end_orphan_masters, parse_load, remote_command,
    set_direct_default, ssh_failure, SSH,
};
pub use types::{
    copy_between, expand_home, output, CancelHandle, Closer, Cmd, CmdResult, Ctx, ExitError,
    FileInfo, Host, HostError, HostResult, HostdExt, Info, Load, Proc, ProcStat, Spec, State,
    Usage, Watcher, CHUNK_SIZE, IDLE_REASON,
};
