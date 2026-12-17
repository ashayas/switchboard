# sb-scripts interfaces

`sb-scripts` depends on `sb-core` for every type it already publishes and asks
for everything else through two small traits in
[`src/interfaces.rs`](src/interfaces.rs). Nothing here duplicates an `sb-core`
type.

## Used directly from sb-core

| sb-core item | Used for |
|---|---|
| `traits::AgentRef` (`Arc<Agent>`), `Agent::{snapshot, meta, mu, uid}` | sessions; `uid` keys waiters, states and dirty badges (Go maps keyed by `*Agent`) |
| `Snapshot`, `Meta`, `State`, `Entry`, `EntryKind` | `scriptSession` maps, `phaseOf`, `lastReply` |
| `Settings` (`operators`, `hosts`, `themes`, `theme`, `interfaces`, `interface`, `session_cap`, `last_cwd`, `repo_scripts`, `scripts_muted`) | read functions, mute keys, repo trust |
| `RepoScriptOK`, `PrDraft`, `Pending`, `Limits`, `HostConfig`, `Operator` | repo trust records, filter payloads |
| `group_of`, `agent::provider_name`, `usage::{limit_keys, limit_provider, limit_name}`, `ui_data::{ui_load_sample, ui_resets}`, `style::theme_names`, `reflect::REFLECT_LEAD`, `time::clock`, `gojson::marshal_indent` | the same helpers Go calls |
| `traits::ScriptHost` | implemented by `sb_scripts::ScriptHost` (`src/core_hub.rs`), installed with `Hub::install_scripts` |
| `Hub::{agents, archived, settings, dispatcher, mu, save}` | `CoreHub`, the `ScriptHub` adapter over `sb_core::Hub` |

Other crates: `sb-lisp` (interpreter), `sb-uiscript` (`ACTIONS`, `SESSION_SLOTS`,
`TEXT_TYPES`, `parse_node`, `items`, `Node`, `Action`), `caution-wire::combo`
(key combos), `sb-platform::MOD_KEY`.

## `ScriptHub` — Go `*Hub` (and hub-level helpers)

Every method but `agents` and `settings` has a default, so a mock implements
only what a test needs. `CoreHub` implements the ones `sb-core` supports today.

| Method | Go | Default |
|---|---|---|
| `agents()` | `h.Agents()` | required |
| `archived()` | `h.Archived()` | empty |
| `settings()` | `h.Settings()` | required |
| `dispatcher()` | `h.Dispatcher` | None |
| `goal_done(goal)` | `h.GoalDone` | false |
| `limits()` | `h.Limits()` | empty |
| `here_label()` | `hostLabel("")` | `this Mac` / `this PC` / `this computer` |
| `host_state(name)` | `strings.ToLower(hostState(name).String())` | `unknown` |
| `repo_root(host, folder)` | `repoRoot(on, dir)` | "" |
| `read_repo_file(host, root, name, limit)` | `hosts.get(h).ReadFile(ctx, joinOn(...), limit)` (5s); `Ok(None)` = `host.ErrNotExist` | error |
| `ui_data()` | `uiData(h, uiViewState{Columns: 3, Width: 1400})` | empty |
| `unseen(snap)` | `unseen(s)` | false |
| `reachable(a)` | `reachable(a)` | Ok |
| `reflecting(a)` | `a.reflecting()` | false |
| `theme_names()` | `themeNames(h.Settings())` | `sb_core::style::theme_names` |
| `script_boot()` / `set_script_boot(off, starts)` | `h.scriptsOff`, `h.scriptStarts` + `h.save()` | `(false, 0)` / no-op |
| `views()` / `main_view()` | `h.each`, `h.mainView()` | empty / first native view |
| `update_settings(f)` | `h.UpdateSettings` (must apply synchronously) | no-op |
| `use_ui(name)` | `h.UseUI(func(s){ s.Interface = name })` | no-op |
| `send_from(a, text, origin)` | `a.SendFrom` | no-op (`CoreHub`: `Agent::send_from`) |
| `stop(a)` / `interrupt(a)` | `a.Stop()` / `a.Interrupt()` | no-op |
| `rename(a, title)` / `archive(a)` | `h.Rename` / `h.Archive` | no-op |
| `set_goal_done(goal, done, by_user)` | `h.SetGoalDone` | no-op |
| `report(a, text)` | `h.report` | no-op |
| `post_os(title, body)` | `h.postOS` | no-op |
| `start_session(args, parent, on_agent)` | `m.callCtx(withOnAgent(withScriptParent(ctx, parent), f), "start_session", args)` | error "tool server is not running" |
| `show_widget(args)` | `h.Dispatcher.ShowWidget` | error |
| `ask_user(tool, summary, args)` | `h.Dispatcher.askUser` (blocks) | error |

## `ScriptView` — Go `*View`

Called from script threads; implementations hop to their UI thread (Go
`v.s.Update`). All methods have defaults.

| Method | Go |
|---|---|
| `is_native()` | `v.native` (wins `mainView`) |
| `toast(text)` | `v.toast` |
| `target()` | `v.target()` on the UI thread, ≤300ms |
| `view_info()` | the fields `sb/view` reads (`cols`, `goal`, `project`, `hostOnly`, selected, open) |
| `ui_do(action)` | `uiDo(v, h, act)` |
| `scripts_changed()` | `publish`: `bindScriptKeys`, `drawBar`, `loadUI`/`applyUI`, settings refresh |
| `draw_bar()` | `v.drawBar` |
| `agent_changed(a)` | `v.agentChanged(a)` |

## Stand-ins

* `TileFlag` (Go `tileFlag`, overlap.go) lives here until the UI crate publishes it.
* `ViewInfo` is the read-only bundle `sb/view` needs.

## What other crates call on `ScriptHost`

* `sb-core`: through `sb_core::traits::ScriptHost` (events, touch, turn ends, every filter, banner, poll, turn on, repo notices).
* `sb-mcp`: `script_tool_defs()`, `ScriptHost::tool_call`, `ScriptHost::mcp_start_filter` (Go `scriptStart`).
* `sb-ui`: `menu`, `run_gesture`, `slot_names`, `slot_node`, `overlay_script_slots`, `badges_for`, `banner`, `reg_infos`, `set_muted`, `last_changes`, `eval`, `create_script` + `SCRIPT_STARTERS`, `repo_infos`/`notices`/`approve_repo`/`revoke_repo`/`ignore_repo`, `bar_start`, `split_args`, `key_hint`, `reserve_key`.
* The binary: `ScriptHost::new(Arc::new(hub_adapter), state_path)`, `hub.install_scripts(Arc::new(sh.clone()))`, `boot_scripts(shift_held)`, `scripts_started()`, a 5s `poll()` / `poll_repos_once()` ticker.
