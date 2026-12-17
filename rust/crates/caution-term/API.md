# caution-term API and integration status

Source: `github.com/nullentropy/cterm` v0.3.6, package `term`. Consumer inspected:
`go/term_pane.go`.

## Emulator & rendering architecture

cterm does **not** contain its own VT parser. `term.go` imports Charmbracelet
`x/vt` v0.1.0 (screen, scrollback, modes, replies) and `creack/pty` v1.1.24.
Caution root `termgrid.go` defines JSON runs/cursor and input callbacks;
`terminal/proto/termgrid.go` applies properties; `terminal/ui/termgrid.go` draws
them and emits input. Neither implements a shell emulator.

Rust uses `portable-pty` 0.9 and `vt100` 0.18.1 (built on `vte` 0.15).
- cterm's repeat-count (`CSI b`) bound is applied before VT parsing, including across split reads.
- OSC 11 accepts XParseColor specifications (`#rgb`, `#rrggbb`, `#rrrgggbbb`, `#rrrrggggbbbb`, `rgb:r/g/b`), and OSC 111 resets application background.
- `grid::Grid` ports Go's `render`/`line`/`onFrame`/`mostCommon` over retained `Row`/`Run` buffers so steady-state frames (unchanged or same-sized updates) perform zero heap allocations.
- `sdk::Tab` wires the concrete `caution::term_grid()` node onto `grid::Grid`, batching all changed and removed rows into one `set_term_lines` op, sending `set_term_cursor` only on change, pacing PTY output with 2ms quiet / 16ms max windows on a background thread, and hopping back to the session thread via `Session::pin` (`Pinned<Weak<Tab>>`).

## Switchboard mapping

The `sdk` feature is enabled by default (`default = ["sdk"]`). All Switchboard-facing
types are re-exported at the `caution_term` crate root (and available under `caution_term::sdk`).

| Go API | Rust API | Status |
|---|---|---|
| `Options{Argv, Dir, Env}` | `Options { argv, dir, env }` | Implemented (`env` is `Vec<(String, String)>`) |
| `DefaultFonts`, `LoadFonts` | `DEFAULT_FONTS`, `load_fonts` | Implemented (brace alternatives and `~/` expansion) |
| `DefaultFontSize`, `ClampFontSize` | `DEFAULT_FONT_SIZE`, `clamp_font_size` | Implemented (`14.0`, clamped `8.0..=40.0`) |
| `PrepareBundle` | `prepare_bundle()` | Implemented via `caution::native::in_bundle()` + login shell PATH |
| `Looks`, `LookIndex` | `LOOKS`, `looks::EFFECTS`, `look_index` | Implemented; all 11 GLSL shaders preserved verbatim |
| `NewWindow(session, options)` | `Window::new(&Session, WindowOptions)` | Implemented (strip, multi-tab row, luminance `tab_ink`, resize-centred titles, theme/title sync, FX) |
| `WindowOptions{Fonts, FontSize, Look, Fg, Bg, OnEmpty, OnChange}` | `WindowOptions` | Implemented |
| `Window.Node` | `Window::node(&self) -> caution::Node` | Implemented |
| `Window.Open(options)` | `Window::open(&self, Options) -> Rc<Tab>` | Implemented; spawns PTY on first `grid-size` event |
| `Window.Active`, `Window.Tabs` | `Window::active()`, `Window::tabs()` | Implemented |
| `Window.Select`, `Window.Step` | `Window::select(isize)`, `Window::step(isize)` | Implemented (wraps negative indices, detaches old grid, focuses active grid) |
| `Window.Close(term)` | `Window::close(&Rc<Tab>)` | Implemented (`SIGHUP` on Unix, fallback kill; removes tab on exit and fires `on_empty`) |
| `Window.FontSize`, `Window.SetFontSize` | `Window::font_size()`, `Window::set_font_size(f64)` | Implemented; propagates to all tab grids |
| `Window.Look`, `Window.SetLook` | `Window::look()`, `Window::set_look(&str)` | Implemented; applies `caution::FX` or `clear_effect()` |
| `Term.Argv`, `Term.Title` | `Tab::argv()`, `Tab::title()` | Implemented (OSC title or `argv[0]` basename) |
| `Term.Restart` | `Tab::restart()` | Implemented (`SIGHUP`, reset shown/scrollback/selection, relaunch) |
| `Term.ClearScrollback` | `Tab::clear_scrollback()` | Implemented |
| `Term.Paste` | `Tab::paste(&str)` | Implemented (strips ESC, bracketed paste) |
| `Term.HasSelection`, `Term.SelectedText` | `Tab::has_selection()`, `Tab::selected_text()` | Implemented (single/double/triple-click + drag across scrollback) |
| `Term.CopySelection`, `Term.PasteClipboard` | `Tab::copy_selection()`, `Tab::paste_clipboard()` | Implemented via `Session::write_clipboard` / `Session::read_clipboard` |
| `ViewMenu(window, changed)` | `view_menu(&Window, impl Fn() + 'static) -> caution::Menu` | Implemented (Bigger/Smaller/Actual Size, Look submenu with checkmarks, Next/Previous Look) |

For headless / no-SDK use (`--no-default-features`), `window::Window`, `pty::Term`, `emulator::Emulator`, `grid::Grid`, `selection::Selection`, `mouse::encode`, `keys::encode_key`, `looks::EFFECTS`, and `view::GridSink` remain available without depending on `caution`.

## Known `vt100` vs `x/vt` differences

- `vt100::Cell` does not expose SGR strikethrough (`TermRun::strike` stays `false`) or OSC 12 cursor color.
- Scrollback cap is 10,000 lines; width-resize reflow follows `vt100` semantics rather than `x/vt`.

## Validation

- Unit tests (`src/lib.rs`): incremental/blank row damage, split UTF-8/wide continuation, alternate-screen restore, bracketed paste, scrollback, key encoding, `grid::Grid` run grouping, blank-frame dropping, OSC 11/most-common frame, selection, removed rows, and cursor state.
- End-to-end SDK parity tests (`tests/sdk.rs`, porting Go `term_test.go` over `caution::mem_pair` / `serve_conn` and `Session::headless`): `one_write_renders_as_one_frame` (render pacing), `scrollback_and_selection_work_on_real_output`, `margins_past_screen_do_not_end_app`, `repeat_count_is_bounded_by_screen`, `rows_going_blank_as_frame_changes_are_cleared`, `frame_follows_osc11`, `window_tabs_menus_looks_and_lifecycle`, `tab_restart_launches_fresh_process`, `tab_ink_light_frame_and_resize_centering`, `mouse_forwarding_clears_selection_and_copy_paste_works`.
- Core parity, interaction & PTY tests (`tests/parity.rs`, `tests/interaction.rs`, `tests/pty.rs`).
- Zero-allocation tests (`tests/allocations.rs`): verifies 0 heap allocations in `Emulator::render`, steady-state `grid::Grid::render` (unchanged and same-sized changed frames), and steady-state `sdk::Tab::render`.
