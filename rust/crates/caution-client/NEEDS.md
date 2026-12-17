# Integration status

No blocking upstream requests remain — `caution-proto` (`UiSession` + `CautionWidgets`), `caution-ui`
(all 27 widgets), and `caution-gpu` (`WgpuDevice`, `Renderer`, `Offscreen`, `gputest`) are all wired
end-to-end with zero widget stand-ins.

## Ready for consumers
- **`caution` (SDK)**: `crates/caution/src/native.rs::bridge::run_terminal` can now call
  `caution_client::run_conn(read, write, close, opts)` directly with `caution::mem_pair()` and
  enable the `client` feature.
- **`caution-demo` (goldens/parity)**: `run_conn` / `run_proto_transport` support headless 2×
  opaque-alpha PNG capture via `Options { shot, settle_ms, clicks, frames, frame_ms, in_window_menu,
  menu_auto_hide, .. }` with no GUI window.

## Upstream fix requests (worked around locally in `caution-client`)
- **`caution-ui` / `caution-proto`**: `TableView::apply_rows` (`crates/caution-ui/src/tableview.rs:335`)
  takes `cx: &Ui` and omits `cx.invalidate_widget(id)` (Go `terminal/ui/tableview.go:218` calls
  `t.InvalidateWidget()`), and `caution-proto` (`builder.rs` `"rows"` arm / `ui_adapter.rs::rows`)
  also omits `damage(id)` / `invalidate_widget(w)`. Without invalidation, `op: "rows"` updates
  `TableView.cache` while leaving the widget's retained paint cache clean, so subsequent
  `build_frame` calls reuse the empty table display list. `caution-client` currently works around
  this by invalidating mounted `TableView` widgets whenever `Session::last_seq` advances in `pump`;
  once fixed upstream, `session::invalidate_table_views` can be removed.

## Remaining non-blocking platform notes
- Remote `-addr` HTTP asset fetcher / WebSocket reconnect driver (caller currently supplies
  `fetch: Option<FetchFn>` and an attached `caution_proto::Transport`; `caution-proto` provides
  `websocket::NativeWebSocket`).
- Non-macOS clipboard text/image, native file dialogs, desktop notifications, and Linux/Windows
  tray status items remain no-op/fallback stubs (macOS has full `objc2` parity).
- Platform overlap: reduced-motion query, autorelease pool, and collision-safe Downloads saving
  remain toolkit-local with no `sb-*` crate dependency.
