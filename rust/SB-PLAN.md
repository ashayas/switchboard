# Switchboard → Rust: crate map and working rules

Source of truth: the Go code in `../go` (reference implementation).
Goal: full feature parity. state.json and every on-disk format stay byte-compatible in meaning,
so an existing user's sessions load unchanged.

## Teams and ownership

| Owner | Paths |
|---|---|
| caution-rs lead | `crates/caution*` (GPU UI toolkit; publishes `crates/caution/API.md`) |
| Gemini hosts+scripting lead | `sb-lisp` (lisp/), `sb-scripts` (scripts*.go, script_tools.go), `sb-uiscript` (uiscript/), `sb-hosts` (host/ transport only; depends on sb-sys, NOT on sb-core), `sb-hosts-hub` (hosts.go, hostqueue.go, hostpath.go, transfer.go; Hub-level, depends on sb-core + sb-hosts), `sb-hostd` (hostd/, cmd/switchboard-hostd) |
| switchboard-rs lead (this plan) | everything else, listed below |

Never edit another team's crate. If you need something from it, read its `INTERFACES.md` / `API.md`;
if that is missing, define the smallest trait you need in **your** crate and note it in the section
"Open interface requests" at the bottom of this file.

## My crates and which Go files go where

Files marked (UI) import caution. Port their logic now; leave drawing code for the UI phase.

| Worker | Crate(s) | Go files (root unless a dir) | Go tests to port |
|---|---|---|---|
| **core-A** | `sb-core` (foundation, owns `lib.rs`, `hub.rs`, `agent.rs`, `types.rs`, `state.rs`) | hub.go, agent.go, hub_update.go, sessionload.go, proc.go, stage.go, notify.go + every type stored in state.json (Settings, Meta, State, Entry, Pending, Operator, Account, HostConfig, CloudSettings, Limits, Login, pendingCleanup, themeLook, SpriteDef, HostFolder, RepoScriptOK, saved) | hub_update, restore, relaunch, quit, state_words, perms_unix, datadir_linux, names, counts, origin, open, settings |
| **core-B** | `sb-core` modules `accounts`, `usage`, `limits`, `models`, `providers`, `presets`, `effort`, `caps`, `operator`, `talk`, `reflect`, `idle_bean`, `notes` | account_room.go, limit.go, usage.go (UI), claude_usage.go, codex_usage.go, models.go, providers.go, presets.go, effort.go, caps.go, operator.go, talk.go, reflect.go, idle_bean.go, notes.go | accounts, limit, usage, usage_limits, claude_usage, providers, presets, effort, caps, pace, reflect, notes |
| **core-C** | `sb-core` modules `draft`, `paste`, `compact`, `place`, `window`, `wake`, `stale_ask`, `start_guard`, `slash`, `style`, `sprite`, `gallery`, `ui_data`, `ui_boot`, `widget_agent` | draft.go, paste.go, compact.go, place.go, window.go, wake.go, stale_ask.go, start_guard.go, slash.go, style.go, sprite.go, spritesheet.go, gallery.go, ui_data.go, ui_boot.go, widget_agent.go | draft, compact, window, wake, stale_ask, start_guard, gallery, ui_data, ui_boot, widget |
| **drivers** | `sb-drivers`, `sb-fakeagent` | claude.go, codex.go, gemini.go, cloud.go, cloud_claude.go, handoff.go, testdata/fakeagent | cloud, cloud_claude, queue, steer, shift, markers, terminal |
| **mcp** | `sb-mcp` | mcp.go, dispatcher_host.go, tell_dispatcher.go, operator_tools.go, operator_memory_tool.go, ui_tools.go, theme_tools.go, sprite_tools.go, browser_tools.go | mcp, mcp_argv, dispatcher, dispatcher_host, dispatch_tools, goal, review, operator_tools, ui_tools, theme_tools, sprite_tools |
| **repo** | `sb-repo` | repo/, git.go, worktree_rule.go, adopt.go, changes.go, work.go, work_since.go, finish.go (UI), cleanup.go (UI), archive.go (UI), overlap.go (UI), allow_project.go, editdiff.go, pr_draft.go, demo_changes.go | repo/*_test, git, worktree_rule, adopt, changes, work, work_since, finish, cleanup, archive, overlap, allow_project, editdiff, merged |
| **platform** | `sb-sys` (do this FIRST: sb-hosts depends on it), `sb-platform`, `sb-update`, `sb-opmem`, `sb-widget` | sys/, platform/, update/, opmem/, widget/ | their package tests |
| **app** | `sb-browser`, `switchboard` (binary) | browser.go, browser_outline.go, main.go, demo.go, serve.go, tls.go, attach.go, shell.go, helper.go, container.go, tool_versions.go, link.go, links.go, search.go, seen.go, busy.go, project.go, report.go, probe.go, recap.go, done.go, summary.go, changelog.go, files.go, find.go, copy.go (logic parts of UI files) | browser_outline, tls, attach, shell, tool_versions, link, links, search, seen, busy, report, summary, changelog, files, find, copy, serve |
| **UI phase** (after API.md) | `sb-ui` | focus*.go, wall.go, view.go, settings_view.go, newbar.go, tile.go, hosts_view.go, hosts_editors.go, tour.go, ui_render.go, ui_slots.go, operators_view.go, operator_wall.go, script_view.go, diffview.go, changes_view.go, notes_view.go, note_card.go, image_widget.go, idle.go, idle_walker.go, subview.go, widget_view.go, browser_pane.go, rail.go, look.go, mention.go, term_pane*.go, markdown.go, header.go, talk_view.go, attach_view.go, menubar.go, filepick.go, toast.go, measure.go, icons.go | the matching *_test.go |

A test that mostly exercises your code is yours even if not listed; add a line under "Claims" below.

## Architecture rules (binding for everyone, so crates fit together)

- Edition 2021. **No async in public APIs.** Threads + `parking_lot::Mutex` + `crossbeam-channel`,
  mirroring Go goroutines/mutexes. A crate may use tokio internally (e.g. HTTP/WebSocket) but must not leak it.
- `sb-core` is the bottom of the app. Dependency order:
  `sb-sys → sb-hosts(transport) → sb-repo → sb-core → {sb-hosts-hub, sb-drivers, sb-mcp, sb-scripts, sb-browser} → sb-ui → switchboard`.
  sb-core never depends on drivers/mcp/scripts/ui. When the hub must call up into them it does so
  through traits defined in sb-core (`Driver`, `McpServer`, `ScriptHost`, `BrowserHost`, `ViewSink`)
  that the `switchboard` binary wires up at start-up.
- `Hub` is shared as `Arc<Hub>`, `Agent` as `Arc<Agent>`. Go's `h.mu` / `a.mu` become one `Mutex`
  around an inner state struct. All struct fields are `pub` (crates outside sb-core need them).
  Go methods on Hub/Agent become `impl Hub` blocks in the sb-core module that owns the Go file;
  outside sb-core, use free functions or extension traits taking `&Arc<Hub>`.
- JSON: serde with the exact Go tag names. `omitempty` → `skip_serializing_if`; Go ignores unknown
  fields, so must we (no `deny_unknown_fields`). Go `time.Time` → `sb_core::time::GoTime`
  (RFC3339Nano with offset, zero value `0001-01-01T00:00:00Z`, `omitzero` support).
  `json.RawMessage` → `serde_json::value::RawValue` / `Value`.
- To make compatibility fixtures, you may copy Go type definitions into a throwaway Go program
  under `/tmp` and run it to print JSON. Never modify the Go repo.
- Errors: `anyhow::Result` at the edges, `thiserror` for typed errors that tests match on.
- Port each Go test as a Rust test with the same name in snake_case. They are the parity spec:
  do not weaken an assertion to make it pass; if a test is impossible, mark it `#[ignore = "reason"]`
  and list it under "Skipped tests".

## Git and build protocol

- Each worker works in its own git worktree and branch (given to you at spawn), based on `master`.
- Commit only your own paths. **Never commit `Cargo.lock`** (it is untracked on master on purpose).
- Integrate often (every time your crate builds and its tests pass):
  ```
  git fetch . master 2>/dev/null; git rebase master
  cargo build -p <your crates> && cargo test -p <your crates>
  git merge --ff-only <your-branch>
  ```
  If the ff-merge fails because master moved, rebase and try again. Retry on `index.lock`.
  Never force anything onto master, never rewrite master history, never push (there is no remote).
- `sb-core` must build on master at every merge. Use `todo!("port: <fn>")` for bodies you have not done yet
  rather than leaving code that does not compile.
- Build with `cargo build -p <crate>` / `cargo test -p <crate>`, not the whole workspace, while you work.
  Prefix long full-workspace runs with `agentgrid heavy --`.

## Claims
(add `- <worker>: <go file or test> — reason`)
- drivers: operator_tools_test TestHandoffBrief, TestHandoffBriefAfterLimit, TestHandoffFolder — they test handoff.go
- mcp: tool *schema data* from widget_agent.go (`widgetToolDef`, `widgetTriggers`), notes.go (`annotateToolDef`, `notesPrompt`), work_since.go (`workSinceToolDef`), report.go (`reportToolDef`), script_tools.go (`scriptToolDefs`) and the pure helpers of tool_versions.go (`dispatcherTools`, `sessionToolsFor`, `toolHashes`, `changedTools`, `toolsNote`) live in `sb_mcp::defs` / `sb_mcp::args` — they are the MCP contract and are checked byte-for-byte against Go. The handlers stay with their owners.
- core-C: pure parts of theme_tools.go (tokenRoles, themeDef, buildTheme, parseThemeFile, exportTheme), look.go (parseLook, fileFields, builtinLooks, themeLookOf) and sprite_tools.go (buildSprite, parseSpriteFile, exportSprite, withoutName, setSpriteOn) — gallery.go needs them and sb-core cannot depend on sb-mcp/sb-ui. They live in `sb_core::style` / `sb_core::sprite`; mcp and UI call them.
- core-C: `expandHome` (view.go), `megabytes` (attach.go) as `sb_core::place::expand_home` / `sb_core::paste::megabytes` — pure helpers sb-core needs.
- app: `containedPoint` (browser_pane.go) and TestContainedPoint in `sb_browser::outline::contained_point` — browser_outline_test.go tests it.

## Skipped tests
(add `- <crate>::<test> — reason`)
- sb-browser::tests::live_chrome — extra end-to-end test (not from Go), ignored because it needs Google Chrome; run with `--ignored`.
- app: TestClaudeGetsImageBlocks…/TestClaudeHistory…/TestGeminiGetsAnImageBlock (attach_test.go) are the sb-drivers message shapes. TestLinks markdown cases, TestMdPath, TestNoLinker's markdown half and TestCopyAsMarkdown… need markdown.go (sb-ui): copy tests use Go-generated span fixtures instead.
- sb-repo::the_diff_view_only_builds_rows_for_the_visible_window — caution UI diffview (belongs to `sb-ui`)
- sb-repo::arrows_and_jk_move_between_files_while_changes_is_open — caution UI changes_view keybindings (belongs to `sb-ui`)
- sb-repo::setup_gate — requires Hub + Agent + fakeagent (`sb-core`/`sb-fakeagent`)
- sb-repo::archive_restore — requires Hub state.json persistence (`sb-core`)
- sb-repo::clean_up_mode — requires Hub cleanWall + Archive/Remove (`sb-core`)
- sb-repo::archived_to_dispatcher — requires Hub + mcpServer (`sb-core`/`sb-mcp`)
- sb-repo::a_message_to_an_idle_session_waits_for_its_host_and_goes_on_reconnect — requires Hub + Agent + host reconnect (`sb-core`/`sb-hosts-hub`/`sb-fakeagent`)
- sb-repo::removing_a_remote_session_drops_its_cached_transcript — requires Hub transcript cache removal (`sb-core`)
- sb-repo::a_link_that_drops_during_background_work_interrupts_the_session — requires Agent proc exit state machine (`sb-core`)
- sb-repo::a_symlink_out_of_a_known_repo_on_a_host_needs_approval — requires Hub knownFolder/startFolder (`sb-core`)
- sb-repo::cleanup_for_a_removed_session_survives_a_quit — requires Hub state.json pending cleanups (`sb-core`)
- sb-repo::images_for_codex_on_a_host_go_in_a_private_folder — requires Hub remoteImageFile (`sb-core`/`sb-hosts-hub`)
- sb-repo::work_queued_for_a_connected_host_runs_at_once — requires Hub host queue (`sb-core`/`sb-hosts-hub`)
- sb-repo::an_adopt_finished_after_a_stop_leaves_the_session_stopped — requires Agent finishAdopt (`sb-core`)
- sb-repo::a_cleanup_that_cannot_reach_its_host_is_kept — requires Hub + hostd cleanup queue (`sb-core`/`sb-hostd`)
- sb-repo::background_work_in_an_adopted_log_is_tracked — requires Agent + Claude driver task tracking (`sb-core`/`sb-drivers`)
- sb-repo::an_agent_the_helper_ended_for_quiet_is_not_shown_as_a_crash — requires Agent proc exit reaped handling (`sb-core`)
- sb-repo::quitting_before_a_host_is_set_up_keeps_its_helper_sessions_running — requires Hub StopAll + hostd (`sb-core`/`sb-hostd`)
- sb-repo::adopts_at_once_share_one_connection_to_an_older_helper — requires Hub + hostd oldHelper connection sharing (`sb-core`/`sb-hostd`)
- sb-repo::a_stopped_session_does_not_start_again_when_its_host_returns — requires Hub + Agent + host reconnect (`sb-core`/`sb-hosts-hub`/`sb-fakeagent`)
- sb-mcp::dispatcher_test::{test_the_dispatcher_uses_a_new_model_from_its_next_turn_and_keeps_its_conversation, test_changing_the_dispatcher_model_mid_turn_waits_for_the_turn_to_end} — requires `sb-drivers` ClaudeDriver + `sb-fakeagent` subprocess launch wiring (binary-level integration test)
- sb-mcp::goal_test::{test_done_goals_sort_newest_first_with_untimed_goals_by_activity_and_unknown_last, test_done_times_read_as_ago_for_a_week_then_as_a_date, test_chips_wrap_when_the_next_one_does_not_fit} — UI wall/chip layout helpers (`View::doneGoals`, `agoLabel`, `wrapChips`) owned by `sb-ui`
- sb-mcp::review_test::{test_a_diff_too_large_to_show_keeps_its_notes_hidden, test_a_dismissed_note_cannot_be_written_again} — requires `Hub::settle_notes` + `Agent::annotate`/`dismiss_note` full wiring in `sb-core`
- sb-core::restore::claude_history_comes_back_when_the_folder_is_a_symlink — exercises `claudeDriver.history` which lives in `sb-drivers`. (Note: Go `open_test.go` has only a caution GPU benchmark `BenchmarkOpenConversation`, and `settings_test.go` has only `openRig` UI test helpers.)

## Open interface requests
(add `- <from> needs <what> from <crate/team>`)
- core-C (resolved): `Hub::update_settings` / `Hub::use_ui`, `Agent::deliver` / `Agent::answer` / `Agent::withdraw`, `Hub::flush_reports`, `Hub::repo_root`, and `sb-widget` are all wired across `widget_agent.rs`, `compact.rs`, `ui_boot.rs`, `stale_ask.rs`, `start_guard.rs`, `window.rs`, and `draft.rs` (0 core-C skipped tests).
- core-C (`sb_hosts::Host`): `real_path`, `stat`, `info`, `read_file`, `last_error`, `reconnect` are now wired in `place.rs`, `start_guard.rs`, `wake.rs`, `widget_agent.rs`. `Hub::repo_root(on, dir)` now wraps `sb-repo` over a host. Remaining: optional `terminal(script)` hook on `sb_hosts::Host` (for docker/coder custom terminal commands).
- core-A (resolved): `sb-hosts`, `sb-repo` (`Claims`), `sb-update`, `sb-platform`, and `sb-widget` are now wired in `sb-core/Cargo.toml`.
- core-A defines `sb_core::traits::HostsHub` (hub-level hosts.go/hostqueue.go calls: host_for, host_state, queue_on_host, adopt, late_history, cleanup_loaded, session_env, ...) for sb-hosts-hub (Gemini) to implement and install with `Hub::install_hosts`.
- mcp: (resolved) `sb-mcp::memory` now uses `sb_opmem::{Store, Entry, search, for_prompt, repo_key}` directly (stand-in `MemoryStore` removed).
- mcp: (resolved) `sb-mcp::server::SbHosts` now bridges `sb_hosts::Host` (`relay`, `temp_file`, `write_file`, `remove`, `info`) into `RemoteHosts`.

- sb-platform needs an application-installed `NativePlatform` adapter for main-thread dialogs, URL AppleEvents, notifications, dock icon, shift, motion and window screenshot/clipboard; trait lives in sb-platform. No caution dependency required while its integration API is pending.
- sb-repo: (resolved) command runner and file ops now go through `sb_hosts::Host` via `sb_repo::transport::HostRunner`; `sb_repo::Local` remains only as a dependency-free local runner for tests.
