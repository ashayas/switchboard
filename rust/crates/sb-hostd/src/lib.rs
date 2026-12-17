//! `sb-hostd`: Rust port of Switchboard's remote helper daemon (`hostd/`) and its client.
//!
//! 100% wire-compatible with Go `switchboard-hostd` (JSON-over-newline framing, `Version = 1`,
//! `PartSize = 256 KiB` chunked reassembly, base64 `[]byte`, nanosecond `i64` durations,
//! RFC 3339 Nano timestamps, error kinds, process logs, MCP HTTP relay, and `repo` RPC).

pub mod client;
pub mod gojson;
pub mod http_relay;
pub mod local;
pub mod proto;
pub mod repo;
pub mod server;
pub mod sys;
pub mod transport;

pub use client::{CProc, Dialer, Host, RpcOps, ATTACH_TIMEOUT, HEARTBEAT_EVERY};
pub use http_relay::relay_url;
pub use local::LocalHost;
pub use proto::{
    build_of, build_of_file, err_kind, kind_err, part_size, self_build, set_part_size, slim_input,
    split_ref, Config, ExitInfo, FileArgs, Hello, HttpReq, HttpRes, Knob, LogLine, Msg, ProcInfo,
    StartArgs, StartRes, KIND_GONE, KIND_NOT_EXIST, KIND_OFFLINE, VERSION,
};
pub use repo::{
    checkpoint_ref, dispatch_repo, Added, Bases, DirectRepo, FileWork, Patch, RepoOps, SetupIn,
    SetupOut, WorkIn, WorkOut, Worktree,
};
pub use server::{
    connect, daemon, read_load, socket_dir, socket_ok, socket_path, SConn, Server, IDLE_EXIT,
    IDLE_KILL, KEEP_EXITED, LOG_CAP, RELAY_ANSWER, RELAY_HOLD, TAIL_CAP, WRITE_TIMEOUT,
};
pub use transport::{mem_pipe, DiscardTransport, MemPipeEnd, Transport};

#[cfg(unix)]
pub use transport::UnixTransport;

#[cfg(test)]
mod tests;
