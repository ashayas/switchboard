# sb-hosts-hub

Hub-level host management for the Switchboard Rust port. Port of the Go files
`hosts.go`, `hostqueue.go`, `hostpath.go` and `transfer.go` (and their tests
`hostpath_test.go`, `transfer_test.go`).

## Where it sits

```
sb-sys → sb-hosts (transport) → sb-repo → sb-core → sb-hosts-hub → sb-ui → switchboard
```

| Crate | Owns | Depends on |
|---|---|---|
| `sb-hosts` | `host/`: the `Host` / `Proc` transport trait and its local, ssh, docker, offline implementations | `sb-sys` only |
| `sb-hosts-hub` (this crate) | the hub's view of hosts: registry, applying settings, connection state, per-host work queues, cleanups, repo transfer | `sb-hosts`, `sb-repo`, `sb-core` |

`sb-hosts` cannot know about the hub (`sb-repo` and `sb-core` depend on it), so everything in
the Go `main` package that drives hosts with hub state lives here, one level above `sb-core`.
sb-core reaches it only through `sb_core::traits::HostsHub`, which [`Hosts`] implements; the
binary installs it with `hub.install_hosts(...)` before `hub.restore()`.

## Modules

| Module | Go | What |
|---|---|---|
| `hosts` | hosts.go | `Hosts` (the service), `apply_hosts`, `host_state_changed`, `reconnected`, `late_history`, `take_dropped` / `resume_dropped`, `host_rows`, `remote_home`, `short_path_on`, `account_env` / `session_env`, `host_cap`, `account_key`, `translate_folder`; also `whichOn`, `hostReady`, `hostReal`, `wakeIdle`, `suspended`, `waitConnected`, `claudeConfigDir`, `hostLoginVar` (place.go / presets.go / helper.go / claude.go helpers that need the registry) |
| `queue` | hostqueue.go | `queue_on_host`, `retry_on_host`, `flush_host_queue`, `clean_up`, `queue_cleanup` / `cleanup_loaded`, `link_failure`, `end_proc`, `split_ref` (hostd.SplitRef) |
| `path` | hostpath.go | `join_on`, `rel_on`, `clean_remote`, `within_on` (mcp.go), `go_rel` (Go `filepath.Rel`), `read_repo_pairs` (the save step of hosts_editors.go `reposEditor`) |
| `transfer` | transfer.go | `send_repo`, `local_clone`, `fetch_branch`, `unfetched`, `carry_bundle` / `Bundle`, `branch_checked_out`, `origin_without_secrets`, `tracking_name`; `upload_resumable` (helper.go) |
| `registry` | git.go `hostSet`, `missingHost`, hosts.go `failedHost` | `HostRegistry` (`get` / `put` / `drop_host` / `close_all`, helper inheritance), `MissingHost`, `FailedHost` |
| `adapter` | — | `impl sb_core::traits::HostsHub for Hosts` |
| `errors` | `%w` / `errors.Is` | `wrap` keeps Go's message and the cause chain; `is_offline`, `is_deadline`, `is_not_exist`, `is_gone`, `is_no_helper`; `NoHelper` (Go `errNoHelper`) |
| `interfaces` | — | `HostFactory`, `HostServices` (see INTERFACES.md) |

## Conventions

* **No copies of sb-core types.** `Settings`, `HostConfig`, `RepoMap`, `Account`, `Meta`,
  `PendingCleanup`, `Limits`, `Login`, `Hub`, `Agent` are used directly, and so is the `sb_hosts::Host` transport
  (sb-core's `HostApi` / `HostProc` / `HostState` are now aliases of it). Hub state Go keeps on
  `*Hub` (`hostConfs`, `hostQueue`, `hostDown`, `dropped`, `cleanups`, `reports`, `hostRetry`,
  `applyMu`) is the matching `HubInner` / `Hub` field; `Hosts` keeps only a `Weak<Hub>`, the
  registry, and the `which_on` cache.
* **Existing helpers are reused**, not re-ported: `Settings::{host, accounts_on, low_on,
  covers, covers_key, resolve_account, account_env_with}`, `Hub::{limits, usage_why, login_of,
  note_interrupted, queue_cleanup}`, `sb_core::accounts`, `sb_core::caps::{session_cap,
  name_some}`, `sb_core::presets::{preset_wake, idle_minutes}`, `sb_core::providers`,
  `sb_core::usage::{limit_row, login_row}`, `sb_core::place::{clean_path, expand_home}`,
  `sb_hosts::{redact, output, copy_between, expand_home}`, `sb_repo::{Direct, transport,
  real_path, slug, Worktree}`.
* **Threads, not async.** Goroutines are `std::thread::spawn`, `time.AfterFunc` is
  `sb_core::signal::Timer`, locks are `parking_lot`. Never hold `hub.mu` or an agent's `mu`
  while calling views, scripts, services or `Agent::changed`. Lock order is Go's:
  `hub.apply_mu` → `hub.mu`.
* **Errors.** Public calls return `anyhow::Result`. Messages match Go's `err.Error()` text
  (`wrap(what, cause)` prints `"<what>: <cause>"`); sentinels are checked through the chain
  with the `is_*` helpers, as Go's `errors.Is` does.
* **Tests** are next to the code (`#[cfg(test)] mod tests`). Go tests keep their names in
  snake_case and their assertions. `testutil.rs` has `TestHost` (an `sb_hosts::Host` on this
  machine's files and processes, with the switches the Go tests get by embedding
  `host.Local`), a recording `TestFactory` / `TestServices`, and `rig()`, a real
  `sb_core::Hub` with `Hosts` installed and fast retry timers.

## Go tests ported

| Go test | Rust test |
|---|---|
| hostpath_test `TestHostPathsAreComparedAsPOSIXPaths` | `path::tests::host_paths_are_compared_as_posix_paths` |
| hostpath_test `TestARepoPairsHostSideIsCleanedWhenSaved` | `path::tests::a_repo_pairs_host_side_is_cleaned_when_saved` (exercises `read_repo_pairs`, the non-UI half of `reposEditor`) |
| hostpath_test `TestAnOriginSentToAHostCarriesNoCredentials` | `transfer::tests::an_origin_sent_to_a_host_carries_no_credentials` |
| hostpath_test `TestClaudesFolderOnAHostFollowsItsLoginEnvironment` | `hosts::tests::claudes_folder_on_a_host_follows_its_login_environment` |
| hostpath_test `TestAnInterruptedHelperUploadCarriesOnWhereItStopped` | `transfer::tests::an_interrupted_helper_upload_carries_on_where_it_stopped` |
| hostpath_test `TestSendingARepoToARelativeFolderIsRefused` | `transfer::tests::sending_a_repo_to_a_relative_folder_is_refused` |
| transfer_test `TestSendingARepoToAFolderThatCannotBeCheckedTouchesNothing` | `transfer::tests::sending_a_repo_to_a_folder_that_cannot_be_checked_touches_nothing` |
| transfer_test `TestSendingFromADetachedHeadLeavesNoBranchBehind` | `transfer::tests::sending_from_a_detached_head_leaves_no_branch_behind` |

## Claims (code from other Go files that lives here)

These need the host registry or hub-level host state, so sb-core cannot hold them:

* git.go `hostSet` / `missingHost`, `opsOn`, `wt` → `registry`, `Hosts::ops_on`, `queue::worktree_of`
* place.go `hostReady`, `whichOn`, `hostReal`; presets.go `wakeIdle`, `suspended`;
  helper.go `waitConnected`, `uploadResumable`, `HostConfig.quietLimit`;
  claude.go `claudeConfigDir`, `hostLoginVar` → `hosts`, `transfer`
* mcp.go `withinOn`; hosts_editors.go `reposEditor`'s save step → `path`
* caps.go `Agent.holdsSlot`, `Settings.hostCap` → `hosts::{holds_slot, host_cap}` (sb-core
  has the data but not these two yet)

## Known gaps

* `sb_hosts::Host` has no `Suspended()` / `Resume()` outside `HostdExt`, so `wake_idle` and
  `suspended` only see helper hosts (Go also matches a bare `*host.SSH`).
* `sb_hosts::Proc` has no `Ref()` / `Reaped()`, so `HostsHub::proc_ref` / `proc_reaped` keep
  sb-core's defaults (`None` / `false`) until sb-hosts / sb-hostd expose them.
* `sb_core::start_guard::within_on` compares local paths by string prefix; `path::within_on`
  is the faithful port (`relOn` on resolved paths) and is what this crate uses.
* `tune_host` passes the idle limit to sb-hosts' `tune_ssh` / `tune_underlying_ssh`; Go's
  `tuneHost` only sets the wake command (and the helper's idle kill).
