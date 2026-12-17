# sb-scripts

Rust port of Switchboard's `sb/*` scripting engine (Go `scripts.go`,
`scripts_act.go`, `scripts_more.go`, `scripts_read.go`, `scripts_repo.go`,
`scripts_slots.go`, `script_tools.go`). Users write a small Clojure (`sb-lisp`)
in `init.clj` and `scripts/*.clj` next to `state.json`; repositories may carry
a `.switchboard.clj` the user must approve.

## Architecture

```
            sb-core Hub ──install_scripts──▶ sb_core::traits::ScriptHost
                                                  │ (core_hub.rs)
 sb-ui / sb-mcp ─────────────────────────▶  ScriptHost  (host.rs, cheap clone)
                                                  │
                         ┌────────────────────────┼─────────────────────────┐
                    Runner (sh.lk)          Shared (sh.mu)              ScriptHub / ScriptView
            env, loading, call, fibers,   items, badges, banner,       (interfaces.rs; Go *Hub, *View)
            repo envs, store              waiters, rate limits
                         │
                    ScriptEnv (env.rs): Interp slot + registrations (ScriptReg)
                         │
              builtins.rs: every sb/ function, bound by Weak refs
```

| Module | Go | What |
|---|---|---|
| `host.rs` | scripts.go | runner thread, fibers and `park`, `readFiles`/`reload`/`load`/`dryRun`/`swap`/`publish`, `invoke`, `hookFailed`, crash guard, gestures, eval box, timers |
| `hooks.rs` | scripts.go, scripts_more.go, scripts_act.go | `event`, `touch`, badges, `:start-session` (`filterStart`, `barStart`, `scriptStart`), the other filters, waiters, `startArgs`/`startSession`, await helpers |
| `builtins.rs` | `install*`, `restrictRepo` | all `sb/` functions |
| `env.rs` | `scriptEnv`, `repoScope`, `repoScript`, `repoInfo` | environments and repo scopes |
| `reg.rs` | `scriptReg`, `scriptItem`, `regInfo` | registrations, `describe`/`human`/`muteKey` |
| `start.rs` | `startReq`, `filterResult`, `mergeUnset` | the start request |
| `filters.rs` | `filterMerge` | general filter rules |
| `hiccup.rs` | `hiccup`, `hiccupProps` | slot hiccup → interface JSON |
| `slots.rs` | scripts_slots.go | `sb/defslot` rendering and cache |
| `repo.rs` | scripts_repo.go | repo discovery, trust by SHA-256, Settings rows, muting, starters |
| `store.rs` | `loadStore`/`storePut` | `script-state.json` |
| `tools.rs` | script_tools.go | MCP tool defs, `get_script_api` guide, save/delete/list |
| `keys.rs` | `reserveKey`, `scriptCombo`, `keyTaken` | shortcuts |
| `convert.rs` | `toLisp`, `toGo`, `storable`, `denial`, `startHandle` | value conversion |
| `defs.rs`, `util.rs` | constants and small helpers | events, filters, budgets, Go durations |

## Threading (Go parity)

* All script code runs on a runner thread holding the runner lock (Go `sh.lk`,
  here a `Gate`). Jobs arrive on a bounded queue of 512 (`post`); a full queue
  drops the call with a log line, as in Go.
* `wait_for` (2s) / `wait_in` post a job and wait for its answer; callers outside
  the runner never touch interpreters.
* `sb/await` parks: the fiber hands the runner to a fresh thread, saves the
  interpreter's budget state (`Interp::suspend`), **moves the live interpreter
  back into the environment's slot** so other handlers keep running against the
  same globals, releases the lock and waits. On wake it retakes the lock, takes
  the interpreter back and resumes. At most 16 handlers park at once. Time spent
  parked does not count against the budget.
* Locks are never held across a script call; `Runner` (Go's `lk`-guarded
  fields) and `Shared` (Go's `sh.mu`) are locked briefly.

## Lifecycle

1. **Boot** — `boot_scripts(shift_held)`: Shift skips scripts for the run;
   two quick quits in a row (`script_boot` counter ≥ 2) turn scripts off with a
   banner until Reload (`turn_on`). `scripts_started()` resets the counter once
   Switchboard stays up.
2. **Load** — `init.clj`, then `scripts/*.clj` by name, ≤ 32 files of ≤ 64 KB,
   into one fresh environment, under the load budget. Registration functions
   work only while loading, at the top level.
3. **Dry run** — every badge for every session, every slot (session slots per
   row), every `:start-session` filter, all with `dry` calls: no side effects.
4. **Swap** — any error keeps the previous environment and sets the banner
   ("the last working version is still running"). Otherwise the new
   environment replaces the old one, timers restart and `publish` refreshes the
   menu, badges and every view. `poll()` reloads on a changed size/mtime stamp
   and toasts which files changed.

### Registrations

| Function | Kind | Runs |
|---|---|---|
| `sb/defcommand name [opts] f` | `command` | palette, `/name` in the bar, `run_command` actions (`run_gesture`) |
| `sb/bind key label f` | `key` | key press (reserved Switchboard keys refused) |
| `sb/badge :name f` | `badge` | per session on change (`touch`, 250ms debounce) |
| `sb/on :event f` | `on` | `event()` — 16 events, see `SCRIPT_EVENTS` |
| `sb/before :filter f` | `before` | 8 filters, see `SCRIPT_FILTERS` and `FILTER_SPECS` |
| `sb/every "5m" f` | `every` | ticker, ≥ 10s, ≤ 24h |
| `sb/defslot :slot f` | `slot` | `slot_node` when a view draws |

Events skip handlers in the file that caused them: a `:turn-end` caused by that
file's `sb/send!`, and any event from a session that file started (`parent ==
script:<file>`). The dispatcher's own events never reach scripts.

Filters: `:start-session` may change only `:operator :host :account :goal
:title`; repo filters and bar starts only fill empty fields (`merge_unset`, never
the host). A failing `:start-session` filter is never switched off: dispatcher
starts ask the user, bar starts start without it and show a banner. Other filters
merge string changes to writable keys, may refuse where allowed (`sb/deny`), and
are skipped when slow (2s; `:pick-sprite` 150ms).

## Safety budgets

| Call | Steps | Time |
|---|---|---|
| load | 2,000,000 | 2s |
| command, key, handler, timer | 1,000,000 | 1s (not counting `sb/await`) |
| filter | 200,000 | 50ms |
| badge | 50,000 | 20ms per session |
| slot | 200,000 | 50ms per render |

A handler, filter, badge or slot that fails 3 times in a row is switched off
until reload, with a banner. Rate limits: `sb/send!` + `sb/tell-dispatcher!` 10
a minute, `sb/notify!` + `sb/widget!` 6 a minute, `sb/start!` 6 per 10 minutes,
`sb/after` 100 pending, the store 500 keys of ≤ 8 KB per file. `sb/act :allow`
and `:always` need a user gesture. Messages may not start with `[switchboard]`.

Repo scripts load only after the user approves the exact SHA-256 of the text
(`Settings.repo_scripts`), see only their repo's sessions, may call only
`REPO_ALLOWED` functions (others are replaced by refusing stubs), may register
only badges, `<repo>/<name>` commands and the `REPO_FILTERS`.

## sb-core integration

```rust
let hub = sb_core::Hub::new(bins, &state_path);
let sh = sb_scripts::ScriptHost::new(Arc::new(MyHub::wrap(sb_scripts::CoreHub::new(&hub))), &state_path);
hub.install_scripts(Arc::new(sh.clone()));   // sb_core::traits::ScriptHost
hub.restore();
sh.boot_scripts(shift_held);
// every 5s: sh.poll(); sh.poll_repos_once();
```

`CoreHub` covers what `sb-core` publishes today (sessions, settings, dispatcher,
limits, crash-guard fields, `send_from`); the binary wraps it to add views,
hosts, the MCP server and the remaining actions. See `INTERFACES.md` for every
up-call and its Go counterpart.

## Tests

`cargo test -p sb-scripts`. `src/tests.rs` ports every test of
`scripts_test.go` (`start_filter`, `load_error_keeps_old`, `script_rules`,
`await_parks`, `store_and_once`, `repo_script_limits`, `start_args`,
`read_helpers`, `starters`; `filter_merge` lives in `start.rs`, `filter_specs` in
`filters.rs`, `hiccup` in `hiccup.rs`, `split_args` in `util.rs`) and adds
coverage for acting, reading, filters, slots, repo trust, muting, the crash
guard, disk reloads, the tools and the `sb-core` trait, against a mock
`ScriptHub`.
