# Integration needs

- caution-ui: no blockers remaining — all 27 widget types (including `extras::{Select, ImageView, ShaderPane}` and `menubar::MenuBar`) are now wired directly onto real `caution-ui` widgets with zero stand-ins.
- caution-client: `UiSession` exposes the nonblocking dirty-flag `pump(now) -> io::Result<bool>`, `next_deadline()` / `next_wait(now)`, `build_frame`, `prev_frame`, `tick_in`, `note_tick`, logical input dispatch methods, `menubar_spec`, and wake callbacks (`Hooks::wake`, `channel_pair_with_wake`, `WebSocketBridge::with_wake`). Wire `caution-client`'s frame loop and `run(transport, Options)` directly onto `UiSession`.
- caution-wire: `UiSession` uses `caution_wire::{ClientRequest, Request, Window, data_uri, REPLY_UNSUPPORTED}`; mount/patch envelopes remain `serde_json::Value` to accept arbitrary wire props without breaking forward compatibility.
