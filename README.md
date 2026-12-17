# [Switchboard](https://nullentropy.github.io/switchboard/)

Switchboard is an app that runs your coding agent sessions side by side.
Each session is a tile that shows what its agent is doing and asks you when it
needs permission.

This repository is a dual-implementation monorepo forked from
[nullentropy/switchboard](https://github.com/nullentropy/switchboard):

- **[`rust/`](rust/)** — a complete 30-crate Rust rewrite of Switchboard and its
  GPU UI toolkit (`caution` + `cterm`), featuring **18/18 bit-exact Metal visual
  parity**, byte-compatible `state.json` / on-disk formats, **1.85×–23.8×**
  faster active UI frames (**3,814×** faster clean-frame fast path), zero-allocation
  steady-state frame loops, and **45.5% smaller** combined release binaries.
- **[`go/`](go/)** — the original upstream Go implementation (`0.38.4`), preserved
  with full git history as the reference implementation.

![Switchboard Wall — 1320×860](.github/assets/switchboard-wall.png)

<details>
<summary>More views: Focused session &amp; compact wall</summary>

#### Session focus view (sidebar, Changes, Terminal, and conversation trace)
![Switchboard Session Focus](.github/assets/switchboard-session.png)

#### Compact responsive wall (1000×700)
![Switchboard Compact Wall](.github/assets/switchboard-compact.png)

</details>

---

## Repository layout

```text
switchboard/
├── rust/                  # 30-crate Rust rewrite (Cargo workspace)
│   ├── Cargo.toml         # Workspace manifest + tuned release profile (thin LTO, stripped)
│   └── crates/
│       ├── caution*       # 11-crate Rust port of caution + cterm (wgpu 31, rustybuzz, swash, WASM)
│       ├── sb-core        # Hub, agents, state.json, accounts, usage, limits, presets, themes
│       ├── sb-drivers     # Claude, Codex, Gemini, cloud hand-off, fakeagent
│       ├── sb-hosts*      # SSH, Docker/devcontainer, Codespaces, Coder, switchboard-hostd
│       ├── sb-lisp*       # Embedded Lisp, uiscript, user scripts & custom interfaces
│       ├── sb-mcp         # Local MCP server for dispatcher, widgets, themes, sprites, browser
│       ├── sb-repo        # Git worktrees, checkpoints, diffs, overlap detection, PR drafts
│       ├── sb-ui          # Wall, focus view, rail, changes, settings, operators, markdown, tour
│       └── switchboard    # Native desktop + `-addr` browser server binary
├── go/                    # Original Go implementation (nullentropy/switchboard 0.38.4)
└── .github/
    ├── assets/            # UI screenshots and Go-vs-Rust benchmark charts
    └── workflows/         # Release automation
```

---

## Performance & Parity (Go vs Rust)

Measured on an idle Apple M2 Pro (pre-compiled binaries, 0 competing builds; Go
10-run spread `< 0.5%`, Rust `--release` with `lto = "thin"`, `codegen-units = 1`,
`strip = "symbols"`).

### CPU Frame & Damage Latency

![CPU Frame & Damage Latency — Go vs Rust](.github/assets/bench-latency.png)

| Benchmark (2,600-widget tree) | Go (quiet min) | Rust (release) | Speedup | Go Allocs / Bytes | Rust Allocs / Bytes |
|---|---:|---:|---:|---:|---:|
| `BuildFrameFull` | 390.0 µs | **211.3 µs** | **1.85×** | 525 / 816.6 KB | **0 / 0 B** |
| `BuildFrameOneLabel` | 195.0 µs | **88.9 µs** | **2.19×** | 318 / 813.7 KB | **5 / 415 B** |
| `BuildFrameClean` | 82.0 µs | **21 ns** | **3,814×** | 3 / 802.9 KB | **0 / 0 B** |
| `LayoutOnly` | 153.8 µs | **57.0 µs** | **2.70×** | 521 / 13.6 KB | **0 / 0 B** |
| `PaintOnly` | 292.5 µs | **153.4 µs** | **1.91×** | 16 / 2.18 MB | **12 / 2.10 MB** |
| `DiffDamageClean` | 52.3 µs | **17.0 µs** | **3.08×** | 0 / 0 B | **0 / 0 B** |
| `DiffDamageMoved` | 66.7 µs | **2.8 µs** | **23.8×** | 79 / 38.8 KB | **0 / 0 B** |

### Per-Frame Heap Allocations

![Per-Frame Heap Allocations — Go vs Rust](.github/assets/bench-allocs.png)

Reused scratch buffers across layout, paint, and damage diffing eliminate
per-frame heap allocations on 5 of 7 benchmarks and cut `BuildFrameOneLabel`
heap traffic by **99.95%** (`813.7 KB → 415 B`), removing GC pause pressure.

### Metal GPU Rendering & Release Binary Size

![Metal GPU Frame Time & Release Binary Size](.github/assets/bench-gpu-and-size.png)

- **Offscreen Metal GPU (`2000×1400` @ 2×, 2,601 draw commands):**
  - `frame_full`: `1.681 ms` (pre-opt) → **`1.360 ms`** (`-19.1%`, **14.9% faster** than Go's `1.598 ms`).
  - `frame_one_label`: `784 µs` → **`469 µs`** (`-40.2%`, including per-frame `wgpu` sync wait).
  - `frame_clean`: `4.08 µs` → **`84.7 ns`** (**48.2× faster**, `-97.9%`).
- **Bit-exact visual parity:** **18/18** offscreen Metal scenes (50.4M pixels)
  match Go baselines with `mean 0.00, max 0` channel difference; **12/12**
  `damageprobe` partial-repaint frames are byte-identical.
- **Release binary sizes (macOS arm64):**

| Binary | Go (`go build`) | Rust (`--release`, tuned) | Delta |
|---|---:|---:|---:|
| `switchboard` | 60.5 MB (60,512,722 B) | **38.6 MB** (38,591,776 B) | **-36.2%** (-21.9 MB) |
| `switchboard-hostd` | 12.5 MB (12,514,642 B) | **1.20 MB** (1,200,624 B) | **-90.4%** (10.4× smaller) |
| **Combined** | **73.0 MB** | **39.8 MB** | **-45.5%** (-33.2 MB) |

---

## Requirements

On every system:

- The `claude` CLI on your `PATH`, signed in. Switchboard will not start
  without it, and the dispatcher runs on it.
- `git` on your `PATH`, for worktrees and checkpoints.
- Optional: the `codex` and `gemini` CLIs, for sessions that use those
  agents. Sign in to each once in a terminal first: `codex login`, or run
  `gemini` once (or set `GEMINI_API_KEY`).

Each agent uses its own login, settings and instruction files.

Linux:

- An X11 or XWayland desktop, a Vulkan 1.3 driver with push descriptors
  (`VK_KHR_push_descriptor` or Vulkan 1.4), and the ALSA library. On Debian
  and Ubuntu these come from `libx11-6`, `libvulkan1`, a Vulkan driver such
  as `mesa-vulkan-drivers`, and `libasound2`.

Windows:

- `claude` from the native installer, so that `claude.exe` is on your
  `PATH`. The npm package installs `claude.cmd`, which cannot pass the
  dispatcher its instructions.
- Direct3D 11/12 (or WARP software renderer fallback).

To build from source:

- **Rust implementation (`rust/`):** Rust stable toolchain (`rustup`, Edition 2021).
- **Go implementation (`go/`):** Go 1.26 or newer (from `go/go.mod`) and a C/C++
  compiler. On macOS, Xcode Command Line Tools (`codesign` and `lipo`). On
  Debian/Ubuntu: `gcc`, `g++`, `pkg-config`, `libvulkan-dev`, `libgl1-mesa-dev`,
  `libx11-dev`, `libxcursor-dev`, `libxi-dev`, `libxinerama-dev`, `libxrandr-dev`,
  `libxxf86vm-dev`, `libasound2-dev`. On Windows: MinGW-w64 `gcc` and `g++`.

---

## Build, Test & Run from Source

### Rust (recommended)

```bash
cd rust

# Build stripped release binaries (target/release/switchboard & switchboard-hostd)
cargo build --release

# Run the native app
cargo run --release --                 # open the desktop window
cargo run --release -- -demo           # pretend sessions, nothing saved
cargo run --release -- -addr :8790     # serve the UI on 127.0.0.1:8790

# Run the full 30-crate workspace test suite
cargo test --workspace
```

### Go (original upstream implementation)

```bash
cd go

go run .                 # open the window
go run . -demo           # pretend sessions, nothing saved
go run . -addr :8790     # serve the UI on 127.0.0.1:8790; open the link it prints, which has the token

# Run tests
go test ./...
```

Common CLI flags (both implementations): `-claude`, `-codex`, and `-gemini`
point at alternate binaries; `-state` sets where the session list and settings
are kept; `-demo-sessions` sets how many pretend sessions `-demo` starts
(default 7); `-default-ui` starts once with the default interface.

### Build the Go desktop bundle

From [`go/`](go/):

```bash
cd go
scripts/app.sh          # macOS -> dist/Switchboard.app (ad hoc signed); Linux -> dist/linux
scripts\app.ps1         # Windows (PowerShell) -> dist\Switchboard.exe
```

On macOS, `scripts/app.sh` builds the remote host helper into `go/hostdbin/`,
then writes `go/dist/Switchboard.app`, ad hoc signed, for your Mac's
architecture. When opened from Finder it takes `PATH` from your login shell, so
it finds the agent CLIs where your terminal does. On Linux, copy into place with
`cp -r go/dist/linux/. ~/.local/`.

### Upstream prebuilt install (Go)

Upstream prebuilt binaries from `nullentropy/switchboard`:

- **macOS / Linux:** `curl -fsSL https://raw.githubusercontent.com/nullentropy/switchboard/main/install.sh | sh`
- **Windows (PowerShell):** `irm https://raw.githubusercontent.com/nullentropy/switchboard/main/install.ps1 | iex`

If macOS quarantines a zip downloaded in a browser, clear it with
`xattr -dr com.apple.quarantine /Applications/Switchboard.app`.

---

## Reference

### Keyboard shortcuts

Press `?` or the Shortcuts button for the full list. On Linux and Windows,
press Ctrl where this table says Cmd.

| Key | Action |
|---|---|
| `Cmd+K` | Commands: every action and session |
| `Cmd+N` | New session |
| `Cmd+L` | Write in the open session, or ask the dispatcher |
| `J` `K` | Move between sessions |
| `Enter` | Open the selected session, write in the open one, or send the answers to a question |
| `Cmd+1` to `Cmd+9` | Open a session by position |
| `A` or `Cmd+Y` | Allow what the selected or first waiting session asks |
| `Shift+A` or `Cmd+Shift+Y` | Always allow it for that session |
| `D` or `Cmd+Shift+D` | Deny it |
| `Cmd+J` | Jump to the next session that needs you |
| `.` | Interrupt the turn |
| `Cmd+E` | Edit the newest pending message |
| `Cmd+Shift+E` | Interrupt and send pending messages now |
| `R` | Rename |
| `Cmd+Delete` | Remove |
| `Esc` | Leave the message box, then back to all sessions |
| `Cmd+,` | Settings |

### The dispatcher

The bar at the bottom of the window talks to the dispatcher, a Claude session
whose tools act on the wall. It can:

- report system load and list or read sessions,
- start a session in a folder with claude, codex or gemini,
- send a session a message, interrupt it or stop it,
- remove a stopped session, unless its worktree has uncommitted or unmerged
  work,
- read and save themes.

Give it a goal that needs several sessions and it splits the work and starts
one session per task under a shared goal name. It cannot answer permission
prompts. Those stay with you.

Its tools are served over MCP by Switchboard on `127.0.0.1`, on a random
port and path chosen at startup. Each Claude session gets its own random
path on the same port, which offers only `show_widget` and acts only on that
session.

Session processes run at a lower priority than the dispatcher and the
window. Switchboard checks CPU and memory every 15 seconds while a session
is working. It tells the dispatcher when the machine becomes overloaded and
when it recovers. The dispatcher then holds back new sessions and can pause
the busiest one that is building or testing.

### Widgets

Claude sessions and the dispatcher can show widgets in their conversation
with the `show_widget` tool: a table, progress bars, a list of keys and
values, a bar or line chart, a row of buttons, or a short form. The tool
never asks for permission. Switchboard draws every widget itself from a
fixed schema, in plain text with an optional good, warn or bad tone. A widget
cannot open links or files, and it cannot draw outside its card in the
conversation.

The agent updates a widget by showing it again with the same id. Clicking a
button or submitting a form locks the widget and sends the agent a message
with the answer. The message does not appear in the conversation. If the
session is working or waiting on a permission prompt, the answer waits in
the pending list until the turn ends. Clearing it there makes the widget
answerable again. A widget the user answered cannot be changed.

Limits per call: 64 KB of input, 500 rows and 12 columns in a table, 200
characters per cell, 200 points per chart series and two series, 12 form
fields and 6 buttons. A conversation holds up to 50 widgets. Widgets are
rebuilt from Claude's transcript after a restart, and unanswered ones still
work. Codex and Gemini sessions do not get the tool.

When the dispatcher shows a widget, the strip says so and Open shows its
conversation.

### Hosts

A session can run on another machine over ssh, in a Docker container or dev
container, or in a GitHub Codespace or Coder workspace. Add one in Settings >
Hosts, then pick it in the Host row of New session. The wall and the
dispatcher stay on this Mac; the agent, git and the repo are on the host.

For ssh, name an alias from `~/.ssh/config` or `user@host`. Switchboard runs
your own `ssh` with `BatchMode=yes`, so a host that asks for a passphrase or a
new host key needs one connect in a terminal first.

The repo must already be on the host, or be sent there with Send a repo to
`<host>` in the command palette. The agent CLIs must be installed and signed in
on the host. Test in Settings > Hosts checks each one and shows the command
that fixes it.

On ssh hosts and containers Switchboard installs a helper,
`switchboard-hostd`, that owns the agent processes. A session keeps working
through a dropped connection or a sleeping laptop, and the wall catches up
when the host is back. While a host is away its sessions show Offline.

### Accounts

An account is a named set of environment variables that picks an agent login,
such as `CLAUDE_CONFIG_DIR=~/.claude-work` for a second Claude account,
`CODEX_HOME` for Codex or `GEMINI_CLI_HOME` for Gemini. Sign in once in a
terminal with the variable set. This Mac and each host have their own
accounts, and New session has an Account row when there is more than one.

### Cloud hand off

Switchboard can hand a task to Claude Code on the web or Codex cloud, and
Bring back fetches the result. Claude needs no setup. Codex needs its cloud
environment id. A Cloud tile shows no activity, prompts or cost.

### After a restart

Quitting Switchboard ends every agent process on this Mac and on plain ssh
hosts, and each session keeps the state it had. Sessions on a host with the
helper keep running, and the next launch picks them up. When the app opens
again, a session that had finished its turn or was waiting on
you shows as Ready, and one that had failed shows as Failed.
A session that was in the middle of a turn shows as Interrupted. Only a
session that you or the dispatcher stopped shows as Stopped. A message to any
of them resumes its conversation.

If any session was interrupted, Switchboard lists them when it opens. Resume
all tells each one that Switchboard restarted mid-turn and to carry on where
it left off. Not now leaves them Interrupted.

### Themes

Settings has five themes: Gruvbox (the default), Graphite, Paper, Phosphor and
Amber. Ask the dispatcher for another and it saves a named theme that then
appears in Settings.

Dispatcher model in Settings picks Default or one of the Claude models. It is
kept across restarts and takes effect on the dispatcher's next turn.

### Interfaces

Ask the dispatcher to change how the window is laid out or what it shows,
such as a denser wall or a rail row with each session's cost, and it saves
a named interface and switches to it. An interface can replace the title
bar, the wall, each session's tile, each session's row in the side rail,
and what shows when there are no sessions. Anything it leaves out stays as
it was. The dispatcher command bar, an open conversation, permission
prompts, dialogs, Settings, the command palette and the menus always stay
the same.

An interface reads the same session details the dispatcher sees and can
only use Switchboard's own actions, such as opening a session or answering a
prompt. It cannot read files, run commands or reach the network. If part of
it fails to draw, that part shows the default with a short notice.

Interface in Settings picks Default or a saved interface, and Use default
interface in the command palette switches back. To start once with Default
without changing the saved choice, run `switchboard -default-ui` or hold
Shift while Switchboard starts. If Switchboard quits within ten seconds of
starting with an interface on, twice in a row, it switches to Default and
tells the dispatcher. The interface stays saved.

### Where things are stored

Both the Go and Rust implementations share the same on-disk formats and paths:

| | macOS | Linux | Windows |
|---|---|---|---|
| Session list and settings | `~/Library/Application Support/switchboard/state.json` | `~/.config/switchboard/state.json` | `%APPDATA%\switchboard\state.json` |
| Worktrees | `~/Library/Application Support/switchboard/worktrees` | `~/.local/share/switchboard/worktrees` | `%LOCALAPPDATA%\switchboard\worktrees` |
| Log, when run as the app | `~/Library/Logs/Switchboard.log` | `~/.cache/switchboard/switchboard.log` | `%LOCALAPPDATA%\switchboard\switchboard.log` |

On Linux, `XDG_CONFIG_HOME` moves the session list and settings,
`XDG_DATA_HOME` moves worktrees and `XDG_CACHE_HOME` moves the log.

A session started in a repository where another session already works gets
its own worktree on a new `switchboard/<name>` branch.

Before each message you send, the session's folder is saved under
`refs/switchboard/checkpoints` in its repository, without touching your
branch. The button beside a message restores the files to that point.

Closing Switchboard ends every session's process on this Mac. Conversations
stay on disk and resume on your next message, but a prompt that was waiting
for an answer is lost. Sessions on a host with the helper are the exception;
see Hosts.

On a host, worktrees are under `<data folder>/switchboard/worktrees`, where
the data folder is `~/.local/share` on Linux and
`~/Library/Application Support` on macOS.

---

## Credits & License

Switchboard was originally created by [nullentropy](https://github.com/nullentropy)
([nullentropy/switchboard](https://github.com/nullentropy/switchboard)), built on
[nullentropy/caution](https://github.com/nullentropy/caution) and
[nullentropy/cterm](https://github.com/nullentropy/cterm). See [LICENSE](LICENSE).
