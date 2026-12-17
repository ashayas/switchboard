# sb-hosts-hub interfaces

What this crate offers, and what it needs from code that is not published on master yet.

## What it implements

### `sb_core::traits::HostsHub` for `sb_hosts_hub::Hosts`

```rust
let hosts = sb_hosts_hub::Hosts::install(&hub, local_host, factory, services); // = new + hub.install_hosts
hosts.apply_hosts();
hub.restore();
```

| `HostsHub` method | Behaviour |
|---|---|
| `host_for(name)` | `Some(registry.get(name))` (an `Arc<dyn sb_hosts::Host>`); "" is the local host given to `Hosts::new`; unknown names are an offline `MissingHost` |
| `host_state(name)` | Go `hostState`: `Connected` for "" and in a demo run (`hub.demo`), else the transport's state |
| `queue_on_host(name, f)` | Go `queueOnHost`: appends to `HubInner::host_queue`, runs everything queued at once if connected |
| `cleanup_loaded(c)` | Go `queueCleanupLoaded` **without the append**: sb-core already put `c` in `HubInner::cleanups` (state.json load and `Hub::queue_cleanup`). Runs when the host connects; removes `c` from the list and saves once done |
| `session_env(m)` | Go `sessionEnv`: the account's env, sorted `K=V`, `~` expanded on the host |
| `suspended(name)` / `wake_idle(name)` | Go `suspended` / `wakeIdle` (helper hosts; wake errors are logged) |
| `late_history(a)` | Go `lateHistory` via `HostServices::{is_claude_driver, claude_transcript, claude_replay}` |
| `apply_hosts()` | Go `applyHosts` |
| `host_label(name)` | Go `hostLabel` |
| `close_all()` | Go `hosts.closeAll()` |
| `adopt`, `keeps_running`, `detach_kept` | forwarded to `HostServices` (adopt.go / helper.go are not ported here) |
| `proc_ref`, `proc_reaped` | sb-core's defaults: `sb_hosts::Proc` has no `Ref()` / `Reaped()` yet |

The rest of the Go API is inherent methods on `Hosts` (`send_repo`, `fetch_branch`,
`unfetched`, `host_rows`, `remote_home`, `which_on`, `host_ready`, `end_proc`,
`queue_cleanup`, `resume_dropped`, …) and free functions (see lib.rs re-exports).

## What it needs

Both traits are in `src/interfaces.rs`. The `switchboard` binary implements them (it can see
every crate) and passes them to `Hosts::new`. Nothing here duplicates an sb-core type: the
methods take `sb_core::{Hub, Agent, AgentInner, Meta, HostConfig, Settings}` and
`sb_hosts::{Host, Ctx}`.

### `HostFactory` — building connections (no defaults except `inherit` / `begin`)

`Hosts::make_host` does Go `makeHost`'s dispatch (preset first, then `ssh`/"" needing a
target, `docker`/`devcontainer`, otherwise `unknown host kind "…"`) and calls:

| Method | Go | Contract |
|---|---|---|
| `preset_host(&HostConfig) -> anyhow::Result<Arc<dyn Host>>` | `h.makePresetHost(c)` (presets.go) | Codespaces / Coder host for `c.preset`. Errors are shown (redacted) as `could not set up: …` |
| `ssh_host(name, target, opts, wake) -> Arc<dyn Host>` | `host.NewSSH(name, target, opts)`; `s.Wake = wake` | `opts` is `ssh_test_opts()` (`-F $SWITCHBOARD_SSH_CONFIG`) |
| `with_helper(base, &HostConfig) -> Arc<dyn Host>` | `h.withHelper(s, c)` (helper.go) | wrap in the hostd client (whose `as_hostd()` is `Some`) or return `base` for plain ssh |
| `container_host(&HostConfig) -> anyhow::Result<Arc<dyn Host>>` | `h.containerHost(c)` (container.go) | kinds `docker` and `devcontainer` |
| `inherit(next, prev)` (default no-op) | `next.Inherit(prev)` (hostd) | called by `HostRegistry::put` when a new helper client replaces (or follows a retired) one |
| `begin(host)` (default no-op) | `hh.(interface{ Begin() }).Begin()` | start connecting; called after the state watcher is installed |

### `HostServices` — hub up-calls owned elsewhere (all have defaults)

| Method | Go | Owner | Default |
|---|---|---|---|
| `refresh_branch(a)` | `a.refreshBranch()` | sb-core / sb-repo | no-op |
| `refresh_changes(hub, a)` | `h.refreshChanges(a)` | sb-repo (changes.go) | no-op |
| `check_dispatcher(hub)` | `h.checkDispatcher()` | sb-mcp / dispatcher | no-op |
| `load_host_models(hub, on)` | `h.loadHostModels(on)` | sb-core (models.go) | no-op |
| `read_codex_limits(hub, on)` / `read_claude_limits(hub, on)` | `h.readCodexLimits` / `h.readClaudeLimits` | sb-core usage readers | no-op |
| `confirm_reconnect(hub, on, list)` | `v.confirmReconnect(on, list)` on any view | sb-ui | no-op; only called when `HubInner::views` is not empty; the view then calls `Hosts::resume_dropped` |
| `flush_reports(hub)` | `h.flushReports()` | sb-core (hub.go) | no-op; the line is already in `HubInner::reports` |
| `is_claude_driver(a)` | `a.drv.(claudeDriver)` | sb-drivers | `false` |
| `claude_transcript(hub, m)` | `claudeTranscript(h, m)` | sb-drivers | error |
| `claude_replay(&mut AgentInner, bytes)` | `claudeReplay(a, b)` (with `a.mu` held) | sb-drivers | no-op |
| `load_of(hub, on) -> anyhow::Result<String>` | `h.loadOf(on)` + `sys.Load.String()` | sb-core (sessionload.go) | error (row shows "") |
| `update_settings(hub, &mut dyn FnMut(&mut Settings))` | `h.UpdateSettings(fn)` minus `applyHosts` | sb-core (hub.go) | mutate `HubInner::settings`, `fix_dispatcher_place`, `save`, `settings_changed` on every view. `Hosts::update_settings` then re-applies hosts if they were applied |
| `end_without_helper(hub, on, ref)` | `h.endWithoutHelper(on, ref)` | adopt.go owner | error `NoHelper` |
| `old_helper(hub, ctx, cur, build) -> Arc<dyn Host>` | `h.oldHelper(ctx, cur, build)` | adopt.go owner | error `NoHelper`; the result must answer `as_hostd()` |
| `close_old_helper(hub, old)` | `h.closeOldHelper(old)` | adopt.go owner | no-op |
| `adopt(hub, a)` | `h.adopt(a)` | adopt.go owner | no-op |
| `keeps_running(hub, m)` / `detach_kept(hub, kept)` | `h.keepsRunning` / `h.detachKept` | helper.go owner | `false` / no-op |
| `log(msg)` | `log.Printf` | binary | `eprintln!` |

Return an error containing `sb_hosts_hub::NoHelper` (e.g. `anyhow::Error::new(NoHelper)`) from
`end_without_helper` / `old_helper` when the process lives in a helper the host no longer runs:
the cleanup then waits in the host's queue for the next reconnect instead of retrying on a
timer (Go `errNoHelper`).

## Requests to other crates

* **sb-core**: when `Hub::update_settings`, `Hub::flush_reports`, `Agent::refresh_branch`,
  `Hub::load_of` land, the binary's `HostServices` can forward to them. `sb_core::place::remote_home`
  and `start_guard::host_real` can call `hub.hosts().host_for(on)` and use `Host::info` /
  `Host::real_path` now that `HostApi` is `sb_hosts::Host` (as `Hosts::remote_home` / `host_real` do).
* **sb-hosts**: `Suspended()` / `Resume()` on plain ssh hosts and `Ref()` / `Reaped()` on
  `Proc` would close the gaps listed in README.md.
