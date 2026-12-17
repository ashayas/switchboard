# `sb-hostd`

Rust port of Switchboard's remote helper daemon (`hostd/`) and its `switchboard-hostd` binary (`cmd/switchboard-hostd`), designed to be **100% wire-compatible** with the Go Switchboard app and Go `switchboard-hostd` during transition.

## Architecture

- **`gojson.rs`**: Go `encoding/json` byte-compatible serializer/deserializer (`GoFormatter` escaping `<`, `>`, `&`, U+2028/U+2029, Go `strconv` float formatting, standard padded base64 for `[]byte`, nil-slice `null` encoding, nanosecond `i64` durations, and `GoTime` RFC 3339 Nano timestamps).
- **`proto.rs`**: Complete wire protocol (`Version = 1`, `PartSize = 256 KiB`, `Msg`, `frames`, `Hello`, `Config`, `StartArgs`, `StartRes`, `ProcInfo`, `ExitInfo`, `FileArgs`, `HttpReq`, `HttpRes`, `LogLine`, `WireCmd`, `WireSpec`, `WireResult`, `WireFileInfo`, `WireInfo`, error kinds `"notexist"` / `"offline"` / `"gone"`, `build_of`, `self_build`, `split_ref`, `slim_input`).
- **`server.rs`**: Persistent Unix-socket daemon (`Server`, `SConn`, `connect`, `daemon`, `socket_path`, `socket_dir`, `socket_ok`, `read_load`), process supervisor with 64 MiB on-disk JSONL logs + 16 MiB post-cut tail ring buffer + asynchronous stdin feeder thread, idle reaping (`IDLE_KILL`, `IDLE_EXIT`, `KEEP_EXITED`), and loopback MCP HTTP relay (`RELAY_HOLD`, `RELAY_ANSWER`, soft-fail JSON-RPC 2.0 responses).
- **`client.rs`**: Reconnecting client (`Host`, `CProc`, `RpcOps`) implementing `sb_hosts::Host`, `sb_hosts::Watcher`, `sb_hosts::Closer`, and `sb_hosts::HostdExt` with synchronous APIs (`parking_lot::Mutex`, `crossbeam-channel`, OS threads), heartbeat monitoring (`HEARTBEAT_EVERY`), write sequence ack/resend across dropped links, process adoption (`adopt`), and session transfer (`inherit`).
- **`repo.rs`**: `RepoOps` trait and local git-CLI `DirectRepo` implementation matching all 22 `switchboard/repo` RPC operations and JSON shapes, plus `dispatch_repo` for the daemon `"repo"` op.
- **`local.rs`** & **`sys.rs`**: Self-contained local host execution/file operations built directly on `sb-sys` (`start_process`, `kill_tree`, `read_load`, `read_cgroup_load`, `read_procs`, `tree_usage`) plus cross-platform Unix/Linux/Windows helpers (`flock`, `umask`, `setsid`, `SIGHUP`, `systemd-run --user --scope` on Linux).
- **`http_relay.rs`**: Zero-extra-dependency synchronous HTTP/1.1 loopback server & client for MCP tool call relaying with strict `/mcp/...` target validation (`relay_url`).
- **`main.rs`**: CLI entrypoint for `switchboard-hostd version | connect DIR | daemon DIR`.

## Wire Protocol Compatibility

Every RPC frame is a single line of UTF-8 JSON (`Msg`) terminated by `\n`. Frames larger than `PART_SIZE` (256 KiB) are split into `{"id":...,"part":true,"more":...,"data":"<base64>"}` chunks (with a fresh `stream` id for unsolicited server events) so small replies and heartbeats are never head-of-line blocked behind large uploads or output lines.

Supported RPC operations (`op`):
- Control & metadata: `hello`, `ping`, `config`, `info`, `load`, `usage`
- Processes: `run`, `start`, `attach`, `detach`, `write`, `close`, `kill`, `forget`, `procs`, `log`
- Files: `readfile`, `writefile`, `stat`, `remove`, `removeall`, `mkdir`, `realpath`, `copyfile`, `tempfile`, `readat`, `append`, `tempin`, `commit`
- Repository: `repo` (with `kind` naming any of the 22 `RepoOps` methods)
- MCP HTTP Relay: `relay`, `http` (plus server-to-client events `line`, `gap`, `exit`, `http`)

## Daemon & Connect Lifecycle

1. `switchboard-hostd version` prints the 16-hex-char SHA-256 prefix (`BuildOf`) of the binary.
2. `switchboard-hostd connect DIR` validates socket directory ownership/permissions, dials `socket_path(DIR)`, and if no daemon is listening, spawns `switchboard-hostd daemon DIR` in a new session (`setsid`; wrapped in `systemd-run --user --scope --quiet --collect --` on Linux when available), waits up to 10s for the socket, and bridges stdin/stdout to the Unix socket.
3. `switchboard-hostd daemon DIR` ignores `SIGHUP`, takes an exclusive `flock` on `DIR/daemon.lock`, clears stale logs, binds the Unix socket (`0600` in a `0700` user-owned folder; falls back to `~/.switchboard-hostd/<hash>.sock` or `/tmp/switchboard-hostd-<uid>/<hash>.sock` when `DIR/sock` is >= 100 bytes), and serves connections until idle with no live or unacknowledged processes.

## Building & Testing (macOS & Linux)

```sh
cargo build -p sb-hostd --bins
cargo test -p sb-hostd
```

Cross-platform guards (`#[cfg(unix)]`, `#[cfg(target_os = "linux")]`, `#[cfg(target_os = "macos")]`, `#[cfg(not(unix))]`) keep all modules portable across macOS and Linux with zero macOS-only APIs in shared code.
