# Client protocol API

`Session::new(Config)` is a headless, nonblocking protocol state machine with no
UI dependency (available with `--no-default-features`). Host calls `connect_url`,
dials, then `attach(Box<dyn Transport>)`. Native mode uses `channel_pair` or
`channel_pair_with_wake`; serve mode can enable `native-websocket` and dial
`websocket::NativeWebSocket::connect` off the UI thread. Browser hosts construct
`WebSocketBridge` (optionally `.with_wake(wake)`) with platform send/close
callbacks, wrap it in `Rc<RefCell<_>>`, attach a clone, and invoke `push` /
`finish` from WebSocket callbacks.

## Full UI runtime (`feature = "ui"`, enabled by default)

`UiSession::new(Ui, Config, Hooks)` connects `Session`, `Inflater<UiAdapter<CautionWidgets>>`,
`caution-ui`, and `caution-text::Registry` into the complete port of Go `terminal/proto`:

- **Widget inflation (`widgets::CautionWidgets`)**: maps all 27 Go wire widget
  types (`panel`, `label`, `richtext`, `button`, `checkbox`, `textfield`,
  `textarea`, `vstack`, `hstack`, `dock`, `flow`, `scroll`, `grid`, `split`,
  `table`, `tree`, `select`, `progress`, `slider`, `radio`, `tabs`, `dialog`,
  `image`, `shader`, `glass`, `veil`, `termgrid`) onto real `caution-ui` widgets
  with dynamic `ColorRef` theme tokens, `Glass::id_of` reverse mapping, and
  `ScrollView`/`TableView` clip defaults.
- **Font barriers (`FONT_WAIT = 3s`)**: `mount` with `resources.fonts` fetches
  and parses font files (deduplicated by `(family, src)`, inline `data:` URIs or
  `Hooks::fetch`, plus manual `deliver_font` for wasm/custom fetchers), holds
  `mount` and subsequent messages in wire order until all fonts settle or 3s
  elapses, then replays them cleanly. Late font arrivals bump `ui.remeasure()`.
- **Startup status & banners**: `start_connect_timer(now)` arms the 2s slow-start
  status card; `disconnected(now)` displays either the reconnect pill banner (if
  previously mounted) or updates the startup status card; `denied` stops retries
  and shows `"access denied"`; `notice(text, now)` shows a 4s temporary banner.
- **Nonblocking dirty-flag pump & client hooks**:
  - `UiSession::pump(now) -> io::Result<bool>` drains inbound messages, font-load
    completions, async request replies, UI callback events, and expired timers,
    returning `true` if a redraw is needed. (`Session::pump_dirty` provides the
    same dirty flag for headless callers.)
  - `next_deadline()` and `next_wait(now)` combine protocol timers (debounce,
    idle, 250ms resize, 3s font barrier, 2s startup status, 4s notice) with
    `ui.tick_in()`.
  - Frame building: `build_frame(w, h) -> &DisplayList` (clears dirty), `frame()`,
    `prev_frame()`, `tick_in()`, `note_tick()`, `note_dpr(dpr, now)`.
  - Logical input dispatch (forwards to `Ui` and immediately flushes emitted
    widget/global events to `Session`): `pointer_down`, `pointer_move`,
    `pointer_up`, `wheel`, `key_down`, `char_input`, `context_click`,
    `right_down`, `right_up`, `aux_down`, `button`, `window_drag_at`,
    `focused_text`, `sync_text`, `semantics`, `activate`.
  - Lifecycle & platform: `note_resize`, `note_focus`, `note_visible`,
    `note_fullscreen`, `note_system`, `note_file_drag`, `note_file_drop`,
    `menubar_spec(&[MenuSpec])`, `order_menus(&[MenuSpec])`.
  - `Hooks::request` receives `caution_wire::ClientRequest` and a generation-guarded
    `ReplyFn`; when unset, requests automatically reply with `err: "unsupported"`.
