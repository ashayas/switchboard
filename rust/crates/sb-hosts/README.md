# sb-hosts

Rust port of Switchboard's `host/` transport layer.

A `Host` represents a machine or container where commands run and files live:

- **`Local`** (`src/local.rs`) — this machine, running commands directly via `sb-sys`.
- **`SSH`** (`src/ssh.rs`) — a remote machine reached over OpenSSH (also used for GitHub Codespaces and Coder workspaces).
- **`Docker`** (`src/docker.rs`) — a Docker container or dev container reached via `docker exec` and `devcontainer up`.
- **`Offline`** (`src/offline.rs`) — a sentinel host where every operation fails with `HostError::Offline`.

Higher-level host management (host registry, per-host command queues, host-qualified paths, and cross-host transfer coordination) lives in `crates/sb-hosts-hub`. `sb-hosts` intentionally depends only on `sb-sys` (no `sb-core` or `sb-hostd` dependency) so it sits cleanly at the bottom of the transport stack.

## Architecture & Conventions

### Synchronous Public API

Public APIs are strictly synchronous (Edition 2021, no `async`/`await` in the crate API). Concurrency and cancellation use:

- `parking_lot::Mutex` for internal state synchronization.
- `crossbeam-channel` for process completion (`Proc::done`), state/retry wakeups, and shutdown signals.
- OS threads for background keepers, line streaming, and child process reaping.
- `Ctx` / `CancelHandle` (`src/types.rs`) mirroring Go's `context.Context` deadlines and cancellation.

### Go Wire Compatibility (`src/types.rs`)

Wire types (`Cmd`, `CmdResult`, `Spec`, `FileInfo`, `Info`, `State`, `Load`, `Usage`) serialize with Go `encoding/json`-compatible field names, base64-encoded byte slices, nanosecond `i64` durations, and RFC3339 timestamps so `sb-hostd` interoperates seamlessly with the Go app during migration.

Optional hooks on `Host` (`as_watcher`, `as_closer`, `as_hostd`, `last_error`, `reconnect`, `tune_ssh`) mirror Go interface type assertions (`host.Watcher`, `host.Closer`, `hostd` control, and SSH tuning) without introducing Cargo dependency cycles.

## Transports

### `Local` (`src/local.rs`)

- Runs commands via `sb_sys::start_process` (putting each child in its own process group and optionally lowering priority when `Spec::low` is set).
- Resolves executables against `PATH` entries in `Cmd::env` / `Spec::env`.
- Enforces command timeouts and context cancellation by killing the entire process tree (`sysproc::kill_tree`), with a 2 s `WAIT_DELAY` for lingering stdio pipes.
- Provides shared process-plumbing helpers used by `SSH` and `Docker`:
  - `read_lines` (`MAX_LINE = 64 MiB`): streams lines without `\n` or `\r\n`, skipping overlong lines while continuing to deliver subsequent lines.
  - `Tail`: bounded ring-like tail buffer (4 KiB default) for stderr capture.
  - `Pipe` / `start_pipe`: bidirectional stdin/stdout byte stream to a child process, used to dial `sb-hostd` over SSH or Docker.

### `SSH`, Codespaces, and Coder (`src/ssh.rs`)

- **Connection sharing (`ControlMaster`)**: maintains one background `ssh -N -o ControlMaster=yes -o ControlPersist=no` master per host, storing sockets in a private `0700` directory `/tmp/switchboard-<uid>` verified to belong to the current user (`control_dir`). `end_orphan_masters()` cleans up stale control sockets left by exited Switchboard processes.
- **Direct mode**: `direct_default()` (enabled by default on Windows, configurable via `set_direct_default` or per-host `SSH::set_direct`) skips `ControlMaster` and runs each command on its own SSH connection.
- **Background keeper**: `SSH::begin()` keeps the master alive with exponential backoff (1 s up to 60 s), immediate retry via `SSH::reconnect()`, and clean shutdown via `SSH::close()`.
- **Idle suspension**: `SSH::suspend()` / `SSH::resume()` close the master while idle (reporting `IDLE_REASON`) and mark processes terminated during an idle close as `Proc::lost() == true`.
- **Probing & login environment**: on connect, runs `PROBE_SCRIPT` to detect OS, architecture (`amd64`/`arm64`), home, temp, data directory, CPU core count, shell, login `PATH`, and login environment (written to `<data>/switchboard/login.env` via `env_file` and sourced by `exec_line`).
- **Codespaces & Coder workspaces**: constructed as plain `SSH` hosts passing the CLI-generated SSH config (`-F <file>`) in `opts`, paired with:
  - `SSH::set_wake(...)` — a local shell command run before each connect attempt (e.g. to start a stopped Codespace or Coder workspace).
  - `SSH::set_explain(...)` — a callback that prepends provider-specific status context (e.g. `"the Codespace is stopped"`) to connection error messages.
- **Port forwarding, metrics, and helper dialing**:
  - `relay` requests reverse TCP port forwarding (`ssh -O forward -R 127.0.0.1:0:127.0.0.1:<port>`) over the control master.
  - `load` and `parse_load` read Linux `/proc/{loadavg,meminfo}` or macOS `sysctl` metrics.
  - `usage` parses remote `ps -A -o pid=,ppid=,%cpu=,rss=,comm=` trees.
  - `dial_stdio` opens a `Pipe` over `SSH::command` for dialing `sb-hostd`.
  - `remote_command` and `terminal` wrap scripts safely for any login shell (including `csh`, `tcsh`, and `fish`).

### `Docker` & Dev Containers (`src/docker.rs`)

- Runs commands inside a container via `docker [--context <ctx>] exec -i [-u <user>] <container> sh -c <script>`.
- Supports interactive `terminal` command formatting, detached execution (`detached` via `docker exec -d`), and helper stdio dialing (`dial_stdio`).
- **Dev containers**: when `folder` is non-empty, `Docker::up()` invokes `devcontainer up --workspace-folder <folder>`, parses its JSON outcome (`containerId`, `remoteUser`, `remoteWorkspaceFolder`), and verifies running state with `docker inspect -f '{{.State.Running}}'`.
  - `Docker::begin()` polls container liveness every `docker_check_every()` (default `DEFAULT_DOCKER_CHECK_EVERY = 15s`, configurable via `set_docker_check_every`).
  - `devcontainer up` runs once at startup and thereafter only when explicitly requested via `Docker::bring_up()` — routine `reconnect()` checks never unexpectedly restart a stopped dev container.
- **Minimal bootstrap surface**: matching Go's `Docker` embedding `Offline`, `Docker` implements `info`, `run`, `mkdir_all`, `write_file`, and `stat` directly, while process streaming, remaining file operations, `load`, `usage`, and `relay` return `HostError::Offline` until wrapped by `sb-hostd`.

## Quoting, Redaction, and `sb-sys` Integration

- **Shell quoting (`src/quote.rs`)**: `quote` produces POSIX- and `zsh`-safe tokens (quoting leading `-` and `=` as well as metacharacters), `join` and `line` format command lines, `wrap` base64-encodes scripts with `base64 -D` / `base64 -d` fallback for BSD/GNU portability, and `login_env` / `env_file` preserve multi-line values while stripping exported bash functions (`BASH_FUNC_*%%`) and per-session variables.
- **Secret redaction (`src/redact.rs`)**: `redact` masks Anthropic API keys (`sk-ant-...`), case-insensitive `Bearer ...` tokens, and `/mcp/...` tool-server paths without pulling in a regex crate, matching Go RE2 semantics.
- **`sb-sys` integration (`src/sysproc.rs`)**:
  - Delegates `start_process`, `parse_proc_load`, `parse_sysctl_load`, and `read_load` directly to `sb-sys` with `From` conversions between `sb_sys::{Load, Usage, Proc}` and the Go-wire types in `crate::types`.
  - Provides `Reaper` (race-free child waiting and signaling that never signals a reaped PID), cross-platform `own_group` / `shell_cmd` / `owned_by_me` / `process_alive`, kernel process-table tree termination (`kill_tree` / `end_trees` using `libproc` on macOS and `/proc` on Linux), and Go-exact `parse_procs` / `tree_usage`.

## Building & Testing

```sh
cargo build -p sb-hosts
cargo test -p sb-hosts
```

Unit tests run without external dependencies on both macOS and Linux. Live OpenSSH integration tests in `src/ssh.rs` automatically run when `SWITCHBOARD_TEST_SSH` is set (for example, `SWITCHBOARD_TEST_SSH="-p 2222 user@host"`), and skip cleanly when unset.
