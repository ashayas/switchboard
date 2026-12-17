# sb-core architecture (read this before touching sb-core)

Owner: core-A. Port of hub.go, agent.go, proc.go, hub_update.go, sessionload.go,
stage.go, notify.go and every type stored in state.json.

## Modules

| Module | What |
|---|---|
| `types` | All state.json types (`Saved`, `Settings`, `Meta`, `Operator`, `HostConfig`, `Account`, `PendingCleanup`, `HostFolder`, `RepoScriptOK`, `CloudSettings`, `CloudRef`, `Limits`, `ThemeLook`, `SpriteDef`, `Note`, `About`, `Lines`/`Claims`) and in-memory value types (`State`, `EntryKind`, `Entry`, `Pending`, `Queued`, `Image`, `Draft`, `Mark`, `Sub`, `Question`, `FileDiff`, `FinishStatus`, `PrDraft`, `CloudTool`, `SlashCmd`, `DispCheck`, `InstallLink`, `Cue`, `Reflection`, `Login`). Go names → Rust CamelCase (`pendingCleanup` → `PendingCleanup`, `themeLook` → `ThemeLook`). **Define no second copy of these anywhere**; add methods with an `impl` block in your module (inherent impls are fine inside sb-core). |
| `time` | `GoTime` = Go `time.Time` (RFC3339Nano, zero `0001-01-01T00:00:00Z`, `omitzero` via `skip_serializing_if = "GoTime::is_zero"`). `time::clock::now()` = Go's `clock()` (tests can pin it with `clock::set`). |
| `gojson` | `marshal` / `marshal_indent`: byte-compatible with Go `encoding/json` (HTML escaping, float format, sorted `BTreeMap` keys). `null_default`, `nil_vec`, `nil_map`, `bytes` (base64) serde helpers. Use these whenever you write JSON Go also writes. |
| `state` | state.json read / atomic write / 0600+0700 perms. |
| `hub` | `Hub`, `HubInner`, constructor (`Hub::new` + `Hub::restore`), `save`, views fan-out. |
| `agent` | `Agent`, `AgentInner`, `Snapshot`, `new_id`, `turn_source`, `message_origin`… |
| `proc` | `Proc` (Go `proc`): JSON-RPC `call`/`notify`/`reply`/`route`, `start_proc`. |
| `signal` | `Signal` (a Go `chan struct{}` that is closed once) and `Timer` (`time.AfterFunc`). |
| `traits` | Up-call traits (below). |

core-B / core-C modules are pre-declared in `lib.rs` as empty files: fill them, never edit `lib.rs`.

## Locking model

* `Arc<Hub>`, `Arc<Agent>`. Go `h.mu` → `hub.mu: Mutex<HubInner>`; Go `a.mu` → `agent.mu: Mutex<AgentInner>`. Every field Go reads under the lock lives in the inner struct; all fields are `pub`.
* Other Go mutexes are separate fields (`save_mu`, `stage_mu`, `slot_mu`, `apply_mu`, `procs`); Go `atomic.Bool`s are `AtomicBool`s on `Hub`.
* `hub.dispatcher: Arc<Agent>` is fixed at construction. `agent.hub: Weak<Hub>` (`agent.hub()` upgrades; `None` = Go `newAgent(nil, m)`, see `Agent::detached`).
* Lock order as in Go: never take `hub.mu` while holding `agent.mu` except where Go does (`save` takes hub then each agent, one at a time). Never call views, scripts, drivers or `changed()` with a lock held.
* Go methods called "with a.mu held" are methods on `AgentInner` (`add_entry`, `last_state`, `enqueue_with`, `saved_meta` …). Methods that lock themselves are on `Agent` and take `self: &Arc<Self>` when they need to hand the agent out.
* Go maps keyed by `*Agent` are keyed by `Agent::uid` (u64). Compare agents with `Arc::ptr_eq`.
* Goroutines → `std::thread::spawn`. Go `time.AfterFunc` → `signal::Timer::after`. Closed channels → `signal::Signal`.

## Adding Hub/Agent methods from your module (core-B/C)

```rust
// crates/sb-core/src/usage.rs
use crate::{Hub, Limits};
use std::sync::Arc;
impl Hub {
    pub fn set_limits(self: &Arc<Self>, provider: &str, f: impl FnOnce(&mut Limits)) { ... }
}
```
Name methods in snake_case after the Go name. Outside sb-core (drivers, mcp, hosts-hub, ui) write free functions or extension traits over `&Arc<Hub>` / `&Arc<Agent>`.

## Up-call traits (`traits.rs`) and how other crates hook in

sb-core never depends on crates above it. The binary installs implementations after `Hub::new` and before `Hub::restore`:

```rust
let hub = Hub::new(bins, &state_path);
hub.install_drivers(Arc::new(sb_drivers::Factory::new(&hub)));   // DriverFactory -> Driver
hub.install_hosts(Arc::new(sb_hosts_hub::Hosts::new(&hub)));     // HostsHub
hub.install_scripts(sb_scripts::ScriptHost::new(&hub));          // ScriptHost
hub.install_mcp(...); hub.install_browser(...); hub.install_updater(...);
hub.restore();          // history replay, adopt, cleanups, dispatcher restore
hub.attach(view);       // sb-ui: ViewSink per window
```

| Trait | Go | Implemented by |
|---|---|---|
| `Driver` + `DriverFactory` | `driver`, `driverFor` | sb-drivers |
| `ViewSink` | `*View` callbacks (`agentChanged`, `cue`, …) | sb-ui |
| `ScriptHost` | `*scriptHost` | sb-scripts |
| `McpServer` | `*mcpServer` (`forget`, `mcpToken`) | sb-mcp |
| `BrowserHost` | `*browserHost` | sb-browser |
| `Updater` | `update.Updater` | sb-update (wired by the binary) |
| `HostsHub` | hub-level hosts.go/hostqueue.go (`hostFor`, `hostState`, `queueOnHost`, `adopt`, …) | sb-hosts-hub |
| `ChangesHost` | change/checkout/shell hooks (`refreshChanges`, `changesSoon`, `forgetChanges`, `noteEdits`, `shellStart/End/Drop`) | sb-repo / switchboard |
| `HostApi` / `HostProc` | `host.Host` / `host.Proc` | wired directly to `sb-hosts` |

All trait methods have no-op defaults (except a few required ones) and `as_any()` for downcasting to your concrete type. Need a new up-call? Add it to SB-PLAN "Open interface requests" and core-A adds it.

## Wired crate types
* `types::Claims` → `sb_repo::Claims` (`types::Lines` stays with `PartialEq` + `gojson::null_default` for `state.json` `Meta.shell` and converts `From<&Lines> for sb_repo::Lines`).
* `Entry.widget` / `Entry.answer` stay `Option<serde_json::Value>` until `widget_agent.rs` migrates off its stand-in (`sb-widget` is in `Cargo.toml`).
* `traits::HostApi`/`HostProc`/`HostState`/`HostSpec`/`HostCmd`/`HostResult` → `sb-hosts`.
* `traits::Updater` → implemented for `sb_update::Updater` in `hub_update.rs`.

## state.json compatibility
`tests/state_compat.rs` loads fixtures written by Go (generator in `tests/fixtures/gen_go.txt`) and re-encodes them byte for byte; the only tolerated difference is Go's nil-vs-empty for collections without `omitempty` (Rust writes `null`).
